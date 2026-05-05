pub fn init() {
    // Background polling and advanced scheduling are planned after the local MVP.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_does_not_panic() {
        init();
    }
}
