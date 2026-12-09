//! **The relay's notice** (`docs/pc-shader-relay.md`): the one short message a play request may owe
//! the viewer about the PC shader relay, raised as the television's toast through the app's shared
//! notice ([`super::clock_notice::send_toast`]). The route decides whether one is owed and which
//! (`plx_media::route::take_relay_notice`, once per play request, never per retry); this only words
//! and raises it.

use plx_media::route::RelayNotice;

/// The notice's sentence in the viewer's language.
fn message(notice: RelayNotice) -> String {
    use plx_os::i18n::msg;
    match notice {
        RelayNotice::Unavailable => msg::player_relay_unavailable(),
        RelayNotice::Busy => msg::player_relay_busy(),
        RelayNotice::Failed => msg::player_relay_failed(),
    }
    .to_owned()
}

/// Raise `notice` off the frame thread.
pub(crate) fn raise(notice: RelayNotice) {
    plx_base::eventlog::log(&format!("relay notice: {}", notice.key()));
    super::clock_notice::send_toast("relay notice", message(notice));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The toast's budget (`clock_notice`'s fit test, measured on the television): at most 120
    /// characters, three lines of about 40.
    #[test]
    fn every_shipped_language_fits_the_toast() {
        const LIMIT: usize = 120;
        const LINE: usize = 40;
        const LINES: usize = 3;
        for language in plx_os::i18n::SHIPPED {
            let _guard = plx_os::i18n::language_on_this_thread_for_test(language);
            for notice in [RelayNotice::Unavailable, RelayNotice::Busy, RelayNotice::Failed] {
                let text = message(notice);
                let tag = language.tag();
                assert!(!text.trim().is_empty(), "{tag} {notice:?}: empty");
                let length = text.chars().count();
                assert!(length <= LIMIT, "{tag} {notice:?}: {length} characters: {text}");
                let mut lines = 1;
                let mut width = 0;
                for word in text.split_whitespace() {
                    let w = word.chars().count();
                    if width != 0 && width + 1 + w > LINE {
                        lines += 1;
                        width = w;
                    } else {
                        width += if width == 0 { w } else { 1 + w };
                    }
                }
                assert!(lines <= LINES, "{tag} {notice:?}: wraps to {lines} lines: {text}");
            }
        }
    }
}
