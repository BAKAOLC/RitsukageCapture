use std::sync::{
    atomic::{AtomicBool, Ordering},
    LazyLock,
};

static SYSTEM_ENGLISH: LazyLock<bool> = LazyLock::new(|| {
    !sys_locale::get_locale().is_some_and(|tag| {
        tag.split(['-', '_'])
            .next()
            .is_some_and(|lang| lang.eq_ignore_ascii_case("zh"))
    })
});
static ENGLISH: LazyLock<AtomicBool> = LazyLock::new(|| AtomicBool::new(*SYSTEM_ENGLISH));

pub fn set_language(code: &str) {
    let value = match code {
        "zh-Hans" => false,
        "en" => true,
        _ => *SYSTEM_ENGLISH,
    };
    ENGLISH.store(value, Ordering::Relaxed);
}

#[inline]
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub mod tr {
    include!(concat!(env!("OUT_DIR"), "/translations.rs"));
}

#[macro_export]
macro_rules! tr {
    ($key:ident $(, $value:expr)* $(,)?) => {
        $crate::tr::$key($(&$value),*)
    };
}
