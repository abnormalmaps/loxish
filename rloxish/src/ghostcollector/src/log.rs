macro_rules! log {
    ($($arg:tt)+) => {
        {
            #[cfg(feature = "logging")]
            eprintln!($($arg)+);
        }
    };
    () => {
        {
            #[cfg(feature = "logging")]
            eprintln!();
        }
    }
}
