pub fn init() {
    // OAuth 2.0 flows for Google and Microsoft are planned after the local MVP.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_does_not_panic() {
        init();
    }
}
