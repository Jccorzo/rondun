//! Every screen of the desktop app (desktop/experience.md, section 12.1). A stub for now: the
//! desktop agent adds gpui-kit `=0.13.0` and hot-ui `=0.2.0`. Colours live only in `brand.rs`.

pub use desktop_model::SessionWord;

#[cfg(test)]
mod tests {
    #[test]
    fn views_build_on_the_model() {
        let _ = super::SessionWord::Working;
    }
}
