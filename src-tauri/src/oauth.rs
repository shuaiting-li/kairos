use std::{
    collections::HashMap,
    env,
    future::Future,
    sync::{Mutex, OnceLock},
    time::Duration as StdDuration,
};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use keyring::{Entry, Error as KeyringError};
use oauth2::{
    basic::{BasicClient, BasicTokenResponse},
    reqwest as oauth_reqwest, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    PkceCodeChallenge, RedirectUrl, RefreshToken, Scope, TokenResponse, TokenUrl,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time,
};
use url::Url;

use crate::models::AccountSummary;

const GOOGLE_CLIENT_ID_ENV: &str = "KAIROS_GOOGLE_CLIENT_ID";
const GOOGLE_CLIENT_SECRET_ENV: &str = "KAIROS_GOOGLE_CLIENT_SECRET";
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
const GOOGLE_KEYCHAIN_SERVICE: &str = "com.shuaiting.kairos.oauth.google";
const OAUTH_CALLBACK_TIMEOUT: StdDuration = StdDuration::from_secs(180);
const TOKEN_REFRESH_WINDOW: ChronoDuration = ChronoDuration::seconds(60);
pub const GOOGLE_CALENDAR_LIST_SCOPE: &str =
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
pub const GOOGLE_CALENDAR_EVENTS_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";
const GOOGLE_SCOPES: &[&str] = &[
    "openid",
    "email",
    "profile",
    "https://www.googleapis.com/auth/gmail.readonly",
    GOOGLE_CALENDAR_LIST_SCOPE,
    GOOGLE_CALENDAR_EVENTS_SCOPE,
];
static GOOGLE_TOKEN_CACHE: OnceLock<Mutex<HashMap<String, StoredGoogleToken>>> = OnceLock::new();

pub fn init() {}

pub async fn list_accounts(pool: &SqlitePool) -> Result<Vec<AccountSummary>, String> {
    sqlx::query_as::<_, AccountSummary>(
        "SELECT id, provider, provider_account_id, email, display_name, scopes, connected_at, token_expires_at
         FROM accounts
         ORDER BY provider ASC, email ASC, id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

pub async fn connect_google_account(pool: &SqlitePool) -> Result<AccountSummary, String> {
    let config = GoogleOauthConfig::from_env()?;
    let oauth_http_client = oauth_http_client()?;
    let api_http_client = reqwest::Client::new();
    let token_store = OsGoogleTokenStore;

    let token_response = request_google_token(&config, &oauth_http_client).await?;
    let requested_scopes = google_scopes();
    let refresh_token = token_response
        .refresh_token()
        .map(|token| token.secret().to_string())
        .ok_or_else(|| {
            "Google did not return a refresh token. Try connecting again.".to_string()
        })?;
    let stored_token =
        stored_token_from_response(&token_response, Some(refresh_token), &requested_scopes)?;
    let profile = fetch_google_userinfo(&api_http_client, &stored_token.access_token).await?;
    let keychain_account = keychain_account_for_google_sub(&profile.sub);

    token_store.set(&keychain_account, &stored_token)?;

    let account = match upsert_google_account(
        pool,
        GoogleAccountMetadata {
            provider_account_id: profile.sub,
            email: profile.email,
            display_name: normalize_optional_text(profile.name),
            scopes: stored_token.scopes.clone(),
            token_expires_at: Some(stored_token.expires_at.clone()),
            keychain_account: keychain_account.clone(),
        },
    )
    .await
    {
        Ok(account) => account,
        Err(error) => {
            if let Err(cleanup_error) = token_store.delete(&keychain_account) {
                return Err(format!(
                    "{error}; additionally failed to clean up the Google token: {cleanup_error}"
                ));
            }

            return Err(error);
        }
    };

    cache_google_token(&keychain_account, &stored_token)?;

    Ok(account)
}

pub async fn disconnect_google_account(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<Vec<AccountSummary>, String> {
    let token_store = OsGoogleTokenStore;
    disconnect_google_account_with_store(pool, &token_store, account_id).await
}

pub async fn get_valid_google_access_token(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<String, String> {
    let config = GoogleOauthConfig::from_env()?;
    let oauth_http_client = oauth_http_client()?;
    let token_store = OsGoogleTokenStore;

    get_valid_google_access_token_with_refresh(pool, &token_store, account_id, |token| async {
        refresh_google_token(&config, &oauth_http_client, token).await
    })
    .await
}

async fn request_google_token(
    config: &GoogleOauthConfig,
    http_client: &oauth_reqwest::Client,
) -> Result<BasicTokenResponse, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| format!("Failed to start Google OAuth callback listener: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("Failed to read OAuth callback listener address: {error}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let client = google_oauth_client(config)
        .set_auth_uri(AuthUrl::new(GOOGLE_AUTH_URL.to_string()).map_err(|error| error.to_string())?)
        .set_token_uri(
            TokenUrl::new(GOOGLE_TOKEN_URL.to_string()).map_err(|error| error.to_string())?,
        )
        .set_redirect_uri(RedirectUrl::new(redirect_uri).map_err(|error| error.to_string())?);
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let mut authorization_request = client
        .authorize_url(CsrfToken::new_random)
        .set_pkce_challenge(pkce_challenge)
        .add_extra_param("access_type", "offline")
        .add_extra_param("prompt", "consent");

    for scope in GOOGLE_SCOPES {
        authorization_request = authorization_request.add_scope(Scope::new((*scope).to_string()));
    }

    let (authorize_url, csrf_state) = authorization_request.url();
    let expected_state = csrf_state.secret().to_string();

    tauri_plugin_opener::open_url(authorize_url.as_str(), None::<&str>)
        .map_err(|error| format!("Failed to open Google OAuth consent URL: {error}"))?;

    let callback = time::timeout(
        OAUTH_CALLBACK_TIMEOUT,
        receive_oauth_callback(listener, expected_state),
    )
    .await
    .map_err(|_| "Timed out waiting for Google OAuth callback.".to_string())??;

    client
        .exchange_code(AuthorizationCode::new(callback.code))
        .set_pkce_verifier(pkce_verifier)
        .request_async(http_client)
        .await
        .map_err(|error| format!("Google token exchange failed: {error}"))
}

async fn receive_oauth_callback(
    listener: TcpListener,
    expected_state: String,
) -> Result<OAuthCallback, String> {
    let (stream, _) = listener
        .accept()
        .await
        .map_err(|error| format!("Failed to accept Google OAuth callback: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();

    reader
        .read_line(&mut request_line)
        .await
        .map_err(|error| format!("Failed to read Google OAuth callback: {error}"))?;

    let request_target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "Google OAuth callback was malformed.".to_string())?;
    let callback = parse_oauth_callback_request_target(request_target, &expected_state);
    let (status, body) = if callback.is_ok() {
        (
            "200 OK",
            "<!doctype html><title>Kairos</title><p>Google account connected. You can close this window.</p>",
        )
    } else {
        (
            "400 Bad Request",
            "<!doctype html><title>Kairos</title><p>Google account connection failed. You can close this window.</p>",
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = reader.into_inner();

    stream
        .write_all(response.as_bytes())
        .await
        .map_err(|error| format!("Failed to write Google OAuth callback response: {error}"))?;

    callback
}

fn parse_oauth_callback_request_target(
    request_target: &str,
    expected_state: &str,
) -> Result<OAuthCallback, String> {
    let url = if request_target.starts_with("http://") || request_target.starts_with("https://") {
        Url::parse(request_target)
            .map_err(|error| format!("Invalid Google OAuth callback URL: {error}"))?
    } else {
        Url::parse(&format!("http://127.0.0.1{request_target}"))
            .map_err(|error| format!("Invalid Google OAuth callback URL: {error}"))?
    };

    if let Some(error) = query_param(&url, "error") {
        return Err(format!("Google OAuth returned an error: {error}"));
    }

    let state = query_param(&url, "state")
        .ok_or_else(|| "Google OAuth callback did not include state.".to_string())?;

    if state != expected_state {
        return Err("Google OAuth state mismatch. Try connecting again.".to_string());
    }

    let code = query_param(&url, "code").ok_or_else(|| {
        "Google OAuth callback did not include an authorization code.".to_string()
    })?;

    Ok(OAuthCallback { code })
}

fn query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, value)| value.into_owned())
}

async fn fetch_google_userinfo(
    http_client: &reqwest::Client,
    access_token: &str,
) -> Result<GoogleUserInfo, String> {
    let profile = http_client
        .get(GOOGLE_USERINFO_URL)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| format!("Failed to fetch Google account profile: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Google account profile request failed: {error}"))?
        .json::<GoogleUserInfoResponse>()
        .await
        .map_err(|error| format!("Failed to parse Google account profile: {error}"))?;
    let sub = profile.sub.trim().to_string();
    let email = profile.email.trim().to_string();

    if sub.is_empty() {
        return Err("Google account profile did not include a subject ID.".to_string());
    }

    if email.is_empty() {
        return Err("Google account profile did not include an email address.".to_string());
    }

    Ok(GoogleUserInfo {
        sub,
        email,
        name: profile.name,
    })
}

async fn refresh_google_token(
    config: &GoogleOauthConfig,
    http_client: &oauth_reqwest::Client,
    token: StoredGoogleToken,
) -> Result<StoredGoogleToken, String> {
    let client = google_oauth_client(config).set_token_uri(
        TokenUrl::new(GOOGLE_TOKEN_URL.to_string()).map_err(|error| error.to_string())?,
    );
    let token_response = client
        .exchange_refresh_token(&RefreshToken::new(token.refresh_token.clone()))
        .request_async(http_client)
        .await
        .map_err(|error| format!("Google token refresh failed: {error}"))?;
    let fallback_scopes = token.scopes;

    stored_token_from_response(
        &token_response,
        Some(
            token_response
                .refresh_token()
                .map(|refresh_token| refresh_token.secret().to_string())
                .unwrap_or(token.refresh_token),
        ),
        &fallback_scopes,
    )
}

async fn upsert_google_account(
    pool: &SqlitePool,
    metadata: GoogleAccountMetadata,
) -> Result<AccountSummary, String> {
    let scopes = encode_scopes(&metadata.scopes);
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    let existing_id = sqlx::query_scalar::<_, i64>(
        "SELECT id
         FROM accounts
         WHERE provider = 'google' AND provider_account_id = ?1",
    )
    .bind(&metadata.provider_account_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    match existing_id {
        Some(account_id) => {
            sqlx::query(
                "UPDATE accounts
                 SET email = ?1,
                     display_name = ?2,
                     scopes = ?3,
                     token_expires_at = ?4,
                     keychain_account = ?5
                 WHERE id = ?6",
            )
            .bind(&metadata.email)
            .bind(&metadata.display_name)
            .bind(&scopes)
            .bind(&metadata.token_expires_at)
            .bind(&metadata.keychain_account)
            .bind(account_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| error.to_string())?;
        }
        None => {
            sqlx::query(
                "INSERT INTO accounts (
                    provider, provider_account_id, email, display_name,
                    scopes, connected_at, token_expires_at, keychain_account
                 )
                 VALUES ('google', ?1, ?2, ?3, ?4, datetime('now'), ?5, ?6)",
            )
            .bind(&metadata.provider_account_id)
            .bind(&metadata.email)
            .bind(&metadata.display_name)
            .bind(&scopes)
            .bind(&metadata.token_expires_at)
            .bind(&metadata.keychain_account)
            .execute(&mut *tx)
            .await
            .map_err(|error| error.to_string())?;
        }
    }

    tx.commit().await.map_err(|error| error.to_string())?;
    google_account_summary_by_subject(pool, &metadata.provider_account_id).await
}

async fn disconnect_google_account_with_store<T: GoogleTokenStore>(
    pool: &SqlitePool,
    token_store: &T,
    account_id: i64,
) -> Result<Vec<AccountSummary>, String> {
    let account = google_account_record_by_id(pool, account_id).await?;

    token_store.delete(&account.keychain_account)?;

    let result = sqlx::query("DELETE FROM accounts WHERE id = ?1")
        .bind(account_id)
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Google account was not disconnected.".to_string());
    }

    forget_cached_google_token(&account.keychain_account)?;

    list_accounts(pool).await
}

async fn get_valid_google_access_token_with_refresh<T, F, Fut>(
    pool: &SqlitePool,
    token_store: &T,
    account_id: i64,
    refresh_token: F,
) -> Result<String, String>
where
    T: GoogleTokenStore,
    F: FnOnce(StoredGoogleToken) -> Fut,
    Fut: Future<Output = Result<StoredGoogleToken, String>>,
{
    let account = google_account_record_by_id(pool, account_id).await?;
    if let Some(token) = cached_valid_google_token(&account.keychain_account)? {
        return Ok(token.access_token);
    }

    let token = token_store.get(&account.keychain_account)?;

    if !token_expires_soon(&token.expires_at)? {
        cache_google_token(&account.keychain_account, &token)?;

        return Ok(token.access_token);
    }

    let refreshed_token = refresh_token(token).await?;
    let access_token = refreshed_token.access_token.clone();

    token_store.set(&account.keychain_account, &refreshed_token)?;
    cache_google_token(&account.keychain_account, &refreshed_token)?;

    sqlx::query(
        "UPDATE accounts
         SET token_expires_at = ?1
         WHERE id = ?2",
    )
    .bind(&refreshed_token.expires_at)
    .bind(account_id)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(access_token)
}

async fn google_account_summary_by_subject(
    pool: &SqlitePool,
    provider_account_id: &str,
) -> Result<AccountSummary, String> {
    sqlx::query_as::<_, AccountSummary>(
        "SELECT id, provider, provider_account_id, email, display_name, scopes, connected_at, token_expires_at
         FROM accounts
         WHERE provider = 'google' AND provider_account_id = ?1",
    )
    .bind(provider_account_id)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn google_account_record_by_id(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<AccountRecord, String> {
    sqlx::query_as::<_, AccountRecord>(
        "SELECT keychain_account
         FROM accounts
         WHERE id = ?1 AND provider = 'google'",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await
    .map_err(|error| match error {
        sqlx::Error::RowNotFound => "Google account not found.".to_string(),
        error => error.to_string(),
    })
}

fn stored_token_from_response(
    token_response: &BasicTokenResponse,
    refresh_token: Option<String>,
    fallback_scopes: &[String],
) -> Result<StoredGoogleToken, String> {
    let expires_in = token_response
        .expires_in()
        .ok_or_else(|| "Google token response did not include an expiry.".to_string())?;
    let refresh_token = refresh_token
        .ok_or_else(|| "Google token response did not include a refresh token.".to_string())?;
    let scopes = token_response
        .scopes()
        .map(|scopes| {
            scopes
                .iter()
                .map(|scope| scope.as_ref().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|scopes| !scopes.is_empty())
        .unwrap_or_else(|| fallback_scopes.to_vec());

    Ok(StoredGoogleToken {
        access_token: token_response.access_token().secret().to_string(),
        refresh_token,
        token_type: token_response.token_type().as_ref().to_string(),
        expires_at: expires_at_from_now(expires_in)?,
        scopes,
    })
}

fn expires_at_from_now(expires_in: StdDuration) -> Result<String, String> {
    let duration = ChronoDuration::from_std(expires_in)
        .map_err(|_| "Google token expiry duration was too large.".to_string())?;

    Ok((Utc::now() + duration).to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn token_expires_soon(expires_at: &str) -> Result<bool, String> {
    let expires_at = DateTime::parse_from_rfc3339(expires_at)
        .map_err(|error| format!("Stored Google token expiry is invalid: {error}"))?
        .with_timezone(&Utc);

    Ok(expires_at <= Utc::now() + TOKEN_REFRESH_WINDOW)
}

fn cached_valid_google_token(keychain_account: &str) -> Result<Option<StoredGoogleToken>, String> {
    let token = {
        google_token_cache()
            .lock()
            .map_err(|_| "Google token cache lock was poisoned.".to_string())?
            .get(keychain_account)
            .cloned()
    };

    let Some(token) = token else {
        return Ok(None);
    };

    if token_expires_soon(&token.expires_at)? {
        forget_cached_google_token(keychain_account)?;

        return Ok(None);
    }

    Ok(Some(token))
}

fn cache_google_token(keychain_account: &str, token: &StoredGoogleToken) -> Result<(), String> {
    google_token_cache()
        .lock()
        .map_err(|_| "Google token cache lock was poisoned.".to_string())?
        .insert(keychain_account.to_string(), token.clone());

    Ok(())
}

fn forget_cached_google_token(keychain_account: &str) -> Result<(), String> {
    google_token_cache()
        .lock()
        .map_err(|_| "Google token cache lock was poisoned.".to_string())?
        .remove(keychain_account);

    Ok(())
}

fn google_token_cache() -> &'static Mutex<HashMap<String, StoredGoogleToken>> {
    GOOGLE_TOKEN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn google_scopes() -> Vec<String> {
    GOOGLE_SCOPES
        .iter()
        .map(|scope| (*scope).to_string())
        .collect()
}

fn encode_scopes(scopes: &[String]) -> String {
    scopes.join(" ")
}

fn keychain_account_for_google_sub(google_sub: &str) -> String {
    format!("google:{google_sub}")
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn oauth_http_client() -> Result<oauth_reqwest::Client, String> {
    oauth_reqwest::ClientBuilder::new()
        .redirect(oauth_reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("Failed to build OAuth HTTP client: {error}"))
}

fn google_oauth_client(config: &GoogleOauthConfig) -> BasicClient {
    let client = BasicClient::new(ClientId::new(config.client_id.clone()));

    if let Some(client_secret) = &config.client_secret {
        client.set_client_secret(ClientSecret::new(client_secret.clone()))
    } else {
        client
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GoogleOauthConfig {
    client_id: String,
    client_secret: Option<String>,
}

impl GoogleOauthConfig {
    fn from_env() -> Result<Self, String> {
        let client_id = match env::var(GOOGLE_CLIENT_ID_ENV) {
            Ok(client_id) => Self::from_optional_client_id(Some(client_id)),
            Err(env::VarError::NotPresent) => Self::from_optional_client_id(None),
            Err(env::VarError::NotUnicode(_)) => {
                Err(format!("{GOOGLE_CLIENT_ID_ENV} must be valid Unicode."))
            }
        }?;
        let client_secret = match env::var(GOOGLE_CLIENT_SECRET_ENV) {
            Ok(client_secret) => normalize_secret_env_value(client_secret),
            Err(env::VarError::NotPresent) => None,
            Err(env::VarError::NotUnicode(_)) => {
                return Err(format!("{GOOGLE_CLIENT_SECRET_ENV} must be valid Unicode."));
            }
        };

        Ok(Self {
            client_id: client_id.client_id,
            client_secret,
        })
    }

    fn from_optional_client_id(client_id: Option<String>) -> Result<Self, String> {
        let client_id = client_id.unwrap_or_default().trim().to_string();

        if client_id.is_empty() {
            return Err(format!(
                "{GOOGLE_CLIENT_ID_ENV} is required to connect a Google account."
            ));
        }

        Ok(Self {
            client_id,
            client_secret: None,
        })
    }
}

fn normalize_secret_env_value(value: String) -> Option<String> {
    let value = value.trim().to_string();

    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

trait GoogleTokenStore {
    fn set(&self, keychain_account: &str, token: &StoredGoogleToken) -> Result<(), String>;
    fn get(&self, keychain_account: &str) -> Result<StoredGoogleToken, String>;
    fn delete(&self, keychain_account: &str) -> Result<(), String>;
}

struct OsGoogleTokenStore;

impl GoogleTokenStore for OsGoogleTokenStore {
    fn set(&self, keychain_account: &str, token: &StoredGoogleToken) -> Result<(), String> {
        let entry = Entry::new(GOOGLE_KEYCHAIN_SERVICE, keychain_account)
            .map_err(|error| format!("Failed to access secure token storage: {error}"))?;
        let payload = serde_json::to_string(token)
            .map_err(|error| format!("Failed to serialize Google token payload: {error}"))?;

        entry
            .set_password(&payload)
            .map_err(|error| format!("Failed to save Google token in secure storage: {error}"))
    }

    fn get(&self, keychain_account: &str) -> Result<StoredGoogleToken, String> {
        let entry = Entry::new(GOOGLE_KEYCHAIN_SERVICE, keychain_account)
            .map_err(|error| format!("Failed to access secure token storage: {error}"))?;
        let payload = entry
            .get_password()
            .map_err(|error| format!("Failed to read Google token from secure storage: {error}"))?;

        serde_json::from_str(&payload)
            .map_err(|error| format!("Failed to parse Google token payload: {error}"))
    }

    fn delete(&self, keychain_account: &str) -> Result<(), String> {
        let entry = Entry::new(GOOGLE_KEYCHAIN_SERVICE, keychain_account)
            .map_err(|error| format!("Failed to access secure token storage: {error}"))?;

        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(format!(
                "Failed to delete Google token from secure storage: {error}"
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct StoredGoogleToken {
    access_token: String,
    refresh_token: String,
    token_type: String,
    expires_at: String,
    scopes: Vec<String>,
}

#[derive(Debug, Clone)]
struct GoogleAccountMetadata {
    provider_account_id: String,
    email: String,
    display_name: Option<String>,
    scopes: Vec<String>,
    token_expires_at: Option<String>,
    keychain_account: String,
}

#[derive(Debug, FromRow)]
struct AccountRecord {
    keychain_account: String,
}

#[derive(Debug)]
struct OAuthCallback {
    code: String,
}

#[derive(Debug)]
struct GoogleUserInfo {
    sub: String,
    email: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GoogleUserInfoResponse {
    sub: String,
    email: String,
    name: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        },
    };

    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db;

    #[tokio::test]
    async fn migrations_create_accounts_table() {
        let pool = test_pool().await;
        let exists: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'accounts'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, exists.0);
    }

    #[tokio::test]
    async fn account_upsert_is_idempotent_for_same_google_subject() {
        let pool = test_pool().await;
        let first = upsert_google_account(&pool, test_metadata("google-sub", "a@example.com"))
            .await
            .unwrap();
        let second = upsert_google_account(&pool, test_metadata("google-sub", "b@example.com"))
            .await
            .unwrap();
        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM accounts WHERE provider = 'google' AND provider_account_id = 'google-sub'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(first.id, second.id);
        assert_eq!("b@example.com", second.email);
        assert_eq!(1, count.0);
    }

    #[test]
    fn memory_token_store_round_trips_payload() {
        let store = MemoryGoogleTokenStore::default();
        let token = test_token("access", "refresh", expires_at_in_seconds(3600));

        store.set("google:sub", &token).unwrap();

        assert_eq!(token, store.get("google:sub").unwrap());
    }

    #[tokio::test]
    async fn expired_token_refresh_persists_updated_keychain_payload() {
        let pool = test_pool().await;
        let store = MemoryGoogleTokenStore::default();
        let account = upsert_google_account(&pool, test_metadata("google-sub", "a@example.com"))
            .await
            .unwrap();
        forget_cached_google_token("google:google-sub").unwrap();
        let refreshed_expires_at = expires_at_in_seconds(3600);
        let refreshed = test_token("new-access", "new-refresh", refreshed_expires_at.clone());
        let refresh_calls = Arc::new(AtomicUsize::new(0));

        store
            .set(
                "google:google-sub",
                &test_token("old-access", "old-refresh", expires_at_in_seconds(-3600)),
            )
            .unwrap();

        let refresh_calls_for_closure = Arc::clone(&refresh_calls);
        let access_token =
            get_valid_google_access_token_with_refresh(&pool, &store, account.id, move |token| {
                refresh_calls_for_closure.fetch_add(1, Ordering::SeqCst);

                async move {
                    assert_eq!("old-refresh", token.refresh_token);
                    Ok(refreshed)
                }
            })
            .await
            .unwrap();
        let stored = store.get("google:google-sub").unwrap();
        let row: (String,) = sqlx::query_as("SELECT token_expires_at FROM accounts WHERE id = ?1")
            .bind(account.id)
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!("new-access", access_token);
        assert_eq!("new-access", stored.access_token);
        assert_eq!(refreshed_expires_at, row.0);
        assert_eq!(1, refresh_calls.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn valid_cached_token_skips_secure_store_read() {
        let pool = test_pool().await;
        let store = MemoryGoogleTokenStore::default();
        let account =
            upsert_google_account(&pool, test_metadata("cached-sub", "cached@example.com"))
                .await
                .unwrap();
        let cached = test_token(
            "cached-access",
            "cached-refresh",
            expires_at_in_seconds(3600),
        );
        let refresh_calls = Arc::new(AtomicUsize::new(0));

        cache_google_token("google:cached-sub", &cached).unwrap();

        let refresh_calls_for_closure = Arc::clone(&refresh_calls);
        let access_token =
            get_valid_google_access_token_with_refresh(&pool, &store, account.id, move |_| {
                refresh_calls_for_closure.fetch_add(1, Ordering::SeqCst);

                async move { Err("refresh should not run".to_string()) }
            })
            .await
            .unwrap();

        assert_eq!("cached-access", access_token);
        assert_eq!(0, refresh_calls.load(Ordering::SeqCst));

        forget_cached_google_token("google:cached-sub").unwrap();
    }

    #[tokio::test]
    async fn disconnect_clears_cached_google_token() {
        let pool = test_pool().await;
        let store = MemoryGoogleTokenStore::default();
        let account = upsert_google_account(
            &pool,
            test_metadata("disconnect-sub", "disconnect@example.com"),
        )
        .await
        .unwrap();

        store
            .set(
                "google:disconnect-sub",
                &test_token("access", "refresh", expires_at_in_seconds(3600)),
            )
            .unwrap();
        cache_google_token(
            "google:disconnect-sub",
            &test_token(
                "cached-access",
                "cached-refresh",
                expires_at_in_seconds(3600),
            ),
        )
        .unwrap();

        disconnect_google_account_with_store(&pool, &store, account.id)
            .await
            .unwrap();

        assert!(cached_valid_google_token("google:disconnect-sub")
            .unwrap()
            .is_none());
    }

    #[test]
    fn oauth_callback_rejects_state_mismatch() {
        let error = parse_oauth_callback_request_target(
            "/oauth/google/callback?code=abc&state=wrong",
            "expected",
        )
        .unwrap_err();

        assert!(error.contains("state mismatch"));
    }

    #[test]
    fn missing_google_client_id_returns_clear_error() {
        let error = GoogleOauthConfig::from_optional_client_id(None).unwrap_err();

        assert!(error.contains(GOOGLE_CLIENT_ID_ENV));
        assert!(error.contains("required"));
    }

    async fn test_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        db::run_migrations(&pool).await.unwrap();

        pool
    }

    fn test_metadata(provider_account_id: &str, email: &str) -> GoogleAccountMetadata {
        GoogleAccountMetadata {
            provider_account_id: provider_account_id.to_string(),
            email: email.to_string(),
            display_name: Some("Kairos User".to_string()),
            scopes: google_scopes(),
            token_expires_at: Some(expires_at_in_seconds(3600)),
            keychain_account: keychain_account_for_google_sub(provider_account_id),
        }
    }

    fn test_token(
        access_token: &str,
        refresh_token: &str,
        expires_at: String,
    ) -> StoredGoogleToken {
        StoredGoogleToken {
            access_token: access_token.to_string(),
            refresh_token: refresh_token.to_string(),
            token_type: "bearer".to_string(),
            expires_at,
            scopes: google_scopes(),
        }
    }

    fn expires_at_in_seconds(seconds: i64) -> String {
        (Utc::now() + ChronoDuration::seconds(seconds)).to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    #[derive(Default, Clone)]
    struct MemoryGoogleTokenStore {
        tokens: Arc<Mutex<HashMap<String, StoredGoogleToken>>>,
    }

    impl GoogleTokenStore for MemoryGoogleTokenStore {
        fn set(&self, keychain_account: &str, token: &StoredGoogleToken) -> Result<(), String> {
            self.tokens
                .lock()
                .unwrap()
                .insert(keychain_account.to_string(), token.clone());

            Ok(())
        }

        fn get(&self, keychain_account: &str) -> Result<StoredGoogleToken, String> {
            self.tokens
                .lock()
                .unwrap()
                .get(keychain_account)
                .cloned()
                .ok_or_else(|| "missing token".to_string())
        }

        fn delete(&self, keychain_account: &str) -> Result<(), String> {
            self.tokens.lock().unwrap().remove(keychain_account);

            Ok(())
        }
    }
}
