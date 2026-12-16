use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::timestamp;

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(enabled: bool) {
    VERBOSE.store(enabled, Ordering::Relaxed);
}

pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

pub fn write(args: std::fmt::Arguments<'_>) {
    eprintln!("[{}] {}", timestamp(), args);
}

pub fn write_error(args: std::fmt::Arguments<'_>) {
    eprintln!("[{}] ERROR: {}", timestamp(), args);
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {{
        $crate::log::write(format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {{
        $crate::log::write_error(format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! verbose {
    ($($arg:tt)*) => {{
        if $crate::log::is_verbose() {
            $crate::log::write(format_args!($($arg)*));
        }
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn verbose_toggle() {
        let before = crate::log::is_verbose();
        crate::log::set_verbose(true);
        assert!(crate::log::is_verbose());
        crate::log::set_verbose(false);
        assert!(!crate::log::is_verbose());
        crate::log::set_verbose(before);
    }
}
