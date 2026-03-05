// SPDX-License-Identifier: MPL-2.0

fn main() -> cosmic::iced::Result {
    let requested_languages = i18n_embed::DesktopLanguageRequester::requested_languages();
    cosmic_ext_recorder_applet::i18n::init(&requested_languages);
    cosmic::applet::run::<cosmic_ext_recorder_applet::app::AppModel>(())
}
