//! English and Finnish copy catalogs and locale formatting for Fieldlog web.

use api_types::{DateSection, EntryLocation, ValidationError};
use axum::http::HeaderMap;
pub use fieldlog_web_common::Language;
use fieldlog_web_common::cookie_pairs;
use jiff::Timestamp;
use jiff::tz::{self, TimeZone};

/// Cookie holding the browser's IANA time zone name, which `notes.js` sets from `Intl.DateTimeFormat`.
pub const TIME_ZONE_COOKIE: &str = "fieldlog-tz";
/// Longest accepted time zone name, well above the longest IANA name.
const MAX_TIME_ZONE_NAME: usize = 64;

const EN_COPY: Copy = Copy {
    skip_to_content: "Skip to content",
    nav_main_label: "Main",
    nav_footer_label: "Footer",
    nav_notes: "Notes",
    nav_account: "Account",
    nav_about: "About",
    preview_local: "Local development",
    preview_read_only: "Read-only",
    footer_notebook: "Web notebook",
    footer_privacy: "Privacy",
    footer_terms: "Terms",
    footer_support: "Support",
    language_label: "Language",
    theme_switch_dark: "Switch to dark theme",
    theme_switch_light: "Switch to light theme",
    eyebrow_journal: "Field journal",
    notes_page_title: "Notes",
    notes_heading: "Your notes",
    notes_signed_in_intro: "Notes synced to your account. Use Refresh to load changes from another device.",
    notes_preview_intro: "These notes belong to the shared development account. This list checks for updates every 10 seconds while visible.",
    notes_noscript_link: "Refresh the notebook",
    notes_noscript_suffix: "to see changes.",
    search_label: "Search notes",
    search_placeholder: "Try ‘rain’",
    search_button: "Search",
    refresh_notes: "Refresh",
    search_clear: "Clear",
    searching: "Searching…",
    search_error: "Search couldn't finish. Press Search to retry.",
    pagination_error: "Could not load older notes. Try again.",
    session_expired_error: "Your session expired. Reload the page to sign in again.",
    badge_photo: "Photo",
    badge_audio: "Audio",
    badge_location: "Location",
    open_on_map: "Open in OpenStreetMap",
    show_on_map: "Show on map",
    map_link: "Map",
    export_menu: "Export",
    export_geojson: "GeoJSON for maps",
    export_gpx: "GPX for GPS devices",
    export_csv: "CSV for spreadsheets",
    map_page_title: "Map",
    map_heading: "Notes on the map",
    map_intro: "Notes with a saved location. The map loads its tiles from OpenStreetMap.",
    map_empty: "No notes have a location yet.",
    map_label: "Map of notes",
    map_attribution: "© OpenStreetMap contributors",
    located_notes: "Notes with a location",
    coordinates_copy_action: "Copy coordinates",
    coordinates_copied: "Copied",
    download_photo: "Download photo",
    audio_clip: "Audio clip",
    download_audio: "Download audio",
    audio_unsupported: "This browser can't play the clip. Download it instead.",
    view_full_photo: "View full-size photo",
    close_photo: "Close",
    empty_search_prefix: "No notes match your search. Try another word or",
    empty_search_clear: "clear the search",
    empty_notebook: "No notes have been saved yet. Add one here or in the mobile app to see it in your notebook.",
    older_notes: "Older notes",
    back_to_newest: "Back to newest",
    more_notes: "More notes",
    filter_label: "Show",
    filter_all: "All notes",
    filter_photo: "With photo",
    filter_location: "With location",
    sort_label: "Sort",
    sort_newest: "Newest first",
    sort_oldest: "Oldest first",
    sort_title: "Title",
    section_today: "Today",
    section_yesterday: "Yesterday",
    section_this_week: "This week",
    month_names: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    share_note: "Share",
    share_copied: "Copied note",
    new_note: "New note",
    new_note_page_title: "New note",
    new_note_heading: "New note",
    save_note: "Save note",
    field_photo: "Photos (optional, up to 4)",
    field_photo_hint: "Each photo is resized to a clean JPEG before upload (up to 2560 px, 3 MB).",
    photo_preparing: "Preparing photos…",
    photo_ready: "Photos ready to upload.",
    photo_prepare_error: "Could not prepare this photo. Try a different image.",
    photo_too_large_error: "This photo is still larger than 3 MB after compression. Try a smaller image.",
    photo_preview_alt: "Selected photo preview",
    remove_photo: "Remove photo",
    current_photos: "Current photos",
    add_photos: "Add photos (optional)",
    keep_photo: "Keep this photo",
    remove_audio: "Remove the audio clip",
    field_location: "Location (optional)",
    add_current_location: "Add current location",
    remove_location: "Remove location",
    location_requesting: "Getting current location…",
    decimal_separator: ".",
    location_denied: "Location permission was denied. You can still save the note without a location.",
    location_unavailable: "Could not get your current location right now.",
    validation_invalid_photo: "Photo must be a valid JPEG image up to 2560 × 2560 pixels without extra metadata.",
    validation_photo_too_large: "Photo exceeds the 3 MB limit.",
    validation_upload_unavailable: "Could not finish uploading the note right now. Please try again.",
    stale_form_error: "This form expired. Check your text and submit it again.",
    already_saved_error: "This form already saved a note. Submit it again to save this text as another note.",
    note_page_title: "Note",
    all_notes_link: "← All notes",
    photo_alt: "Photo attached to this note",
    saved_coordinates: "Saved coordinates",
    edit_note: "Edit",
    delete_note: "Delete note",
    refresh_note: "Refresh note",
    delete_note_page_title: "Delete note",
    delete_note_heading: "Delete note",
    delete_note_confirm_body: "This removes this note, including any attached photo and coordinates, from your synced notebook. You can undo it for 10 minutes.",
    delete_note_confirm_button: "Delete note",
    note_deleted: "Deleted",
    draft_restored: "Restored unsaved changes from this browser.",
    discard_draft: "Discard them",
    draft_outdated: "This note changed after you wrote text that was not saved.",
    use_draft: "Use my text",
    discard_outdated_draft: "Discard it",
    undo_delete: "Undo",
    edit_page_title: "Edit note",
    back_to_note: "← Back to note",
    edit_heading: "Edit note",
    conflict_heading: "Latest saved version",
    conflict_intro: "This note changed before you saved. Compare it with your draft below before saving again.",
    field_title: "Title",
    field_note: "Note",
    characters_unit: "characters",
    save_over_conflict: "Save draft over the shown version",
    keep_saved_version: "Keep the saved version",
    save_changes: "Save changes",
    cancel: "Cancel",
    account_page_title: "Account",
    account_heading: "Account",
    account_profile_heading: "Sign-in profile and session",
    account_session_heading: "Session",
    account_manage_profile: "Manage your sign-in profile",
    account_sign_out_help: "Signing out closes this notebook session first. Continue to the sign-in service to end its browser session.",
    account_sign_out: "Sign out",
    account_delete_heading: "Delete your account",
    account_delete_help: "Verify your sign-in before confirming deletion.",
    account_delete_verify: "Verify sign-in",
    provider_page_title: "Continue to sign-in service",
    provider_heading: "Continue to your sign-in service",
    provider_button: "Continue to sign-in service",
    deletion_page_title: "Account deletion",
    deletion_heading: "Account deletion",
    deletion_confirm_body: "This permanently removes your account, synced notes, coordinates, and photos from the live service.",
    deletion_confirm_button: "Permanently delete my account",
    deletion_pending_body: "Your account and synced notes have been removed from the live notebook. Removing your sign-in is pending. The service will keep trying.",
    deletion_check_again: "Check again",
    deletion_complete_body: "Your account, synced notes, and sign-in have been deleted.",
    deletion_entry_body: "You can request deletion without the mobile app. Sign in, open Account, and verify your sign-in before confirming.",
    deletion_entry_cta: "Continue to account settings",
    open_notebook: "Open the notebook",
    note_not_found_title: "Note not found",
    note_not_found_body: "This note might have been deleted. Return to the notebook to see what’s currently saved.",
    notebook_unavailable_title: "Notebook unavailable",
    #[cfg(feature = "local-dev")]
    notebook_unavailable_preview_body: "Fieldlog couldn’t read the saved notes. Check that the backend and database are running, then try again.",
    notebook_unavailable_owned_body: "Fieldlog couldn’t read your saved notes right now. Please try again in a moment.",
    quota_reached_title: "Storage quota reached",
    quota_reached_body: "Your account has reached its storage limit. Free up space by shortening or deleting existing notes, then try again.",
    sign_in_busy_title: "Too many requests",
    sign_in_busy_body: "Too many sign-in requests right now. Wait a moment and try again.",
    sign_in_invalid_title: "Could not complete sign-in",
    sign_in_invalid_body: "Your sign-in session could not be verified or has expired. Return to the notebook and try again.",
    service_unavailable_title: "Service temporarily unavailable",
    service_unavailable_body: "Fieldlog is temporarily unavailable. Please try again in a moment.",
    signed_out_title: "Signed out of Fieldlog",
    signed_out_body: "Your notebook session has been closed. The identity provider session may still be active in this browser.",
    deletion_receipt_missing_title: "Deletion status unavailable",
    deletion_receipt_missing_body: "No active account deletion receipt was found in this browser, or the status check has expired.",
    validation_empty_title: "Title is required.",
    validation_title_too_long: "Title must be at most 120 characters.",
    validation_note_too_long: "Note must be at most 2000 characters.",
    validation_invalid_latitude: "Latitude must be between -90 and 90 degrees.",
    validation_invalid_longitude: "Longitude must be between -180 and 180 degrees.",
    validation_invalid_characters: "Text must not contain NUL characters.",
    validation_invalid_observed_at: "The observation time must be after 1900 and not in the future.",
    field_observed_at: "Observed",
    field_observed_at_hint: "When you saw it, in your local time.",
    validation_invalid_photo_list: "A note holds at most 4 different photos.",
    validation_invalid_tag: "Tags must be 1 to 32 characters without commas.",
    field_tags: "Tags (optional)",
    field_tags_hint: "Separate tags with commas, up to 10.",
    remove_tag: "Remove tag",
    tag_filter_label: "Tag",
    tag_filter_all: "Any tag",
    validation_too_many_tags: "A note holds at most 10 tags.",
};

const FI_COPY: Copy = Copy {
    skip_to_content: "Siirry sisältöön",
    nav_main_label: "Päävalikko",
    nav_footer_label: "Alatunniste",
    nav_notes: "Merkinnät",
    nav_account: "Tili",
    nav_about: "Tietoja",
    preview_local: "Paikallinen kehitystila",
    preview_read_only: "Vain luku",
    footer_notebook: "Verkkomuistikirja",
    footer_privacy: "Tietosuoja",
    footer_terms: "Käyttöehdot",
    footer_support: "Tuki",
    language_label: "Kieli",
    theme_switch_dark: "Vaihda tummaan teemaan",
    theme_switch_light: "Vaihda vaaleaan teemaan",
    eyebrow_journal: "Maastopäiväkirja",
    notes_page_title: "Merkinnät",
    notes_heading: "Merkintäsi",
    notes_signed_in_intro: "Tilillesi synkronoidut merkinnät. Lataa toisen laitteen muutokset Päivitä-painikkeella.",
    notes_preview_intro: "Nämä merkinnät kuuluvat yhteiselle kehitystilille. Luettelo tarkistaa päivitykset 10 sekunnin välein sivun ollessa näkyvissä.",
    notes_noscript_link: "Päivitä muistikirja",
    notes_noscript_suffix: "nähdäksesi muutokset.",
    search_label: "Hae merkinnöistä",
    search_placeholder: "Kokeile esim. ”sade”",
    search_button: "Hae",
    refresh_notes: "Päivitä",
    search_clear: "Tyhjennä",
    searching: "Haetaan…",
    search_error: "Haku ei onnistunut. Yritä uudelleen valitsemalla Hae.",
    pagination_error: "Vanhempia merkintöjä ei voitu ladata. Yritä uudelleen.",
    session_expired_error: "Istuntosi vanheni. Lataa sivu uudelleen kirjautuaksesi sisään.",
    badge_photo: "Kuva",
    badge_audio: "Ääni",
    badge_location: "Sijainti",
    open_on_map: "Avaa OpenStreetMapissa",
    show_on_map: "Näytä kartalla",
    map_link: "Kartta",
    export_menu: "Vie",
    export_geojson: "GeoJSON karttoja varten",
    export_gpx: "GPX GPS-laitteille",
    export_csv: "CSV taulukkolaskentaan",
    map_page_title: "Kartta",
    map_heading: "Merkinnät kartalla",
    map_intro: "Merkinnät, joille on tallennettu sijainti. Kartta lataa karttakuvansa OpenStreetMapista.",
    map_empty: "Yhdellekään merkinnälle ei ole vielä tallennettu sijaintia.",
    map_label: "Merkintöjen kartta",
    map_attribution: "© OpenStreetMapin tekijät",
    located_notes: "Merkinnät, joilla on sijainti",
    coordinates_copy_action: "Kopioi koordinaatit",
    coordinates_copied: "Kopioitu",
    download_photo: "Lataa kuva",
    audio_clip: "Äänileike",
    download_audio: "Lataa äänileike",
    audio_unsupported: "Selain ei voi toistaa leikettä. Lataa se sen sijaan.",
    view_full_photo: "Näytä täysikokoinen kuva",
    close_photo: "Sulje",
    empty_search_prefix: "Yksikään merkintä ei vastannut hakuasi. Kokeile toista hakusanaa tai",
    empty_search_clear: "tyhjennä haku",
    empty_notebook: "Merkintöjä ei ole vielä tallennettu. Lisää merkintä täällä tai mobiilisovelluksessa nähdäksesi sen muistikirjassasi.",
    older_notes: "Vanhemmat merkinnät",
    back_to_newest: "Palaa uusimpiin",
    more_notes: "Lisää merkintöjä",
    filter_label: "Näytä",
    filter_all: "Kaikki merkinnät",
    filter_photo: "Kuvalliset",
    filter_location: "Sijainnilliset",
    sort_label: "Järjestys",
    sort_newest: "Uusimmat ensin",
    sort_oldest: "Vanhimmat ensin",
    sort_title: "Otsikko",
    section_today: "Tänään",
    section_yesterday: "Eilen",
    section_this_week: "Tällä viikolla",
    month_names: [
        "tammikuu",
        "helmikuu",
        "maaliskuu",
        "huhtikuu",
        "toukokuu",
        "kesäkuu",
        "heinäkuu",
        "elokuu",
        "syyskuu",
        "lokakuu",
        "marraskuu",
        "joulukuu",
    ],
    share_note: "Jaa",
    share_copied: "Merkintä kopioitu",
    new_note: "Uusi merkintä",
    new_note_page_title: "Uusi merkintä",
    new_note_heading: "Uusi merkintä",
    save_note: "Tallenna merkintä",
    field_photo: "Kuvat (valinnainen, enintään 4)",
    field_photo_hint: "Jokainen kuva pienennetään siistiksi JPEG-kuvaksi ennen lähetystä (enintään 2560 px, 3 Mt).",
    photo_preparing: "Valmistellaan kuvia…",
    photo_ready: "Kuvat ovat valmiita lähetettäviksi.",
    photo_prepare_error: "Kuvaa ei voitu valmistella. Kokeile toista kuvaa.",
    photo_too_large_error: "Kuva ylittää pakkauksenkin jälkeen 3 Mt rajan. Kokeile pienempää kuvaa.",
    photo_preview_alt: "Valitun kuvan esikatselu",
    remove_photo: "Poista kuva",
    current_photos: "Nykyiset kuvat",
    add_photos: "Lisää kuvia (valinnainen)",
    keep_photo: "Säilytä tämä kuva",
    remove_audio: "Poista äänileike",
    field_location: "Sijainti (valinnainen)",
    add_current_location: "Lisää nykyinen sijainti",
    remove_location: "Poista sijainti",
    location_requesting: "Haetaan nykyistä sijaintia…",
    decimal_separator: ",",
    location_denied: "Sijaintilupa evättiin. Voit silti tallentaa merkinnän ilman sijaintia.",
    location_unavailable: "Nykyistä sijaintia ei voitu hakea juuri nyt.",
    validation_invalid_photo: "Kuvan on oltava kelvollinen enintään 2560 × 2560 pikselin JPEG-kuva ilman ylimääräistä metatietoa.",
    validation_photo_too_large: "Kuva ylittää 3 Mt rajan.",
    validation_upload_unavailable: "Merkinnän lähetys ei onnistunut juuri nyt. Yritä uudelleen.",
    stale_form_error: "Lomake vanheni. Tarkista teksti ja lähetä se uudelleen.",
    already_saved_error: "Tällä lomakkeella on jo tallennettu merkintä. Lähetä se uudelleen tallentaaksesi tekstin uutena merkintänä.",
    note_page_title: "Merkintä",
    all_notes_link: "← Kaikki merkinnät",
    photo_alt: "Merkintään liitetty kuva",
    saved_coordinates: "Tallennetut koordinaatit",
    edit_note: "Muokkaa",
    delete_note: "Poista merkintä",
    refresh_note: "Päivitä merkintä",
    delete_note_page_title: "Poista merkintä",
    delete_note_heading: "Poista merkintä",
    delete_note_confirm_body: "Tämä poistaa tämän merkinnän sekä siihen mahdollisesti liitetyn kuvan ja koordinaatit synkronoidusta muistikirjastasi. Voit perua poiston 10 minuutin ajan.",
    delete_note_confirm_button: "Poista merkintä",
    note_deleted: "Poistettu",
    draft_restored: "Palautettiin tallentamattomat muutokset tästä selaimesta.",
    discard_draft: "Hylkää ne",
    draft_outdated: "Merkintää muutettiin sen jälkeen, kun kirjoitit tekstin, jota ei tallennettu.",
    use_draft: "Käytä omaa tekstiäni",
    discard_outdated_draft: "Hylkää se",
    undo_delete: "Kumoa",
    edit_page_title: "Muokkaa merkintää",
    back_to_note: "← Takaisin merkintään",
    edit_heading: "Muokkaa merkintää",
    conflict_heading: "Uusin tallennettu versio",
    conflict_intro: "Merkintää muutettiin ennen tallennustasi. Vertaa sitä alla olevaan luonnokseesi ennen uutta tallennusta.",
    field_title: "Otsikko",
    field_note: "Muistiinpano",
    characters_unit: "merkkiä",
    save_over_conflict: "Tallenna luonnos näytetyn version päälle",
    keep_saved_version: "Säilytä tallennettu versio",
    save_changes: "Tallenna muutokset",
    cancel: "Peruuta",
    account_page_title: "Tili",
    account_heading: "Tili",
    account_profile_heading: "Kirjautumisprofiili ja istunto",
    account_session_heading: "Istunto",
    account_manage_profile: "Hallitse kirjautumisprofiiliasi",
    account_sign_out_help: "Uloskirjautuminen sulkee ensin tämän muistikirjan istunnon. Jatka tunnistuspalveluun päättääksesi myös sen selainistunnon.",
    account_sign_out: "Kirjaudu ulos",
    account_delete_heading: "Poista tilisi",
    account_delete_help: "Vahvista kirjautumisesi ennen poiston vahvistamista.",
    account_delete_verify: "Vahvista kirjautuminen",
    provider_page_title: "Jatka tunnistuspalveluun",
    provider_heading: "Jatka tunnistuspalveluun",
    provider_button: "Jatka tunnistuspalveluun",
    deletion_page_title: "Tilin poisto",
    deletion_heading: "Tilin poisto",
    deletion_confirm_body: "Tämä poistaa tilisi, synkronoidut merkinnät, koordinaatit ja kuvat pysyvästi palvelusta.",
    deletion_confirm_button: "Poista tilini pysyvästi",
    deletion_pending_body: "Tilisi ja synkronoidut merkinnät on poistettu muistikirjasta. Kirjautumistietojen poisto tunnistuspalvelusta on vielä kesken. Palvelu jatkaa yrittämistä.",
    deletion_check_again: "Tarkista uudelleen",
    deletion_complete_body: "Tilisi, synkronoidut merkinnät ja kirjautumistietosi on poistettu.",
    deletion_entry_body: "Voit pyytää tilin poistoa ilman mobiilisovellusta. Kirjaudu sisään, avaa Tili ja vahvista kirjautumisesi ennen vahvistusta.",
    deletion_entry_cta: "Jatka tiliasetuksiin",
    open_notebook: "Avaa muistikirja",
    note_not_found_title: "Merkintää ei löytynyt",
    note_not_found_body: "Merkintä on saatettu poistaa. Palaa muistikirjaan nähdäksesi tallennetut merkinnät.",
    notebook_unavailable_title: "Muistikirja ei ole käytettävissä",
    #[cfg(feature = "local-dev")]
    notebook_unavailable_preview_body: "Fieldlog ei voinut lukea tallennettuja merkintöjä. Tarkista, että palvelin ja tietokanta ovat käynnissä, ja yritä uudelleen.",
    notebook_unavailable_owned_body: "Fieldlog ei voinut lukea tallennettuja merkintöjäsi juuri nyt. Yritä hetken kuluttua uudelleen.",
    quota_reached_title: "Tallennustila on täynnä",
    quota_reached_body: "Tilisi tallennustilaraja on täyttynyt. Vapauta tilaa lyhentämällä tai poistamalla olemassa olevia merkintöjä ja yritä uudelleen.",
    sign_in_busy_title: "Liikaa pyyntöjä",
    sign_in_busy_body: "Kirjautumispyyntöjä on juuri nyt liikaa. Odota hetki ja yritä uudelleen.",
    sign_in_invalid_title: "Kirjautumista ei voitu viimeistellä",
    sign_in_invalid_body: "Kirjautumisistuntoa ei voitu vahvistaa tai se on vanhentunut. Palaa muistikirjaan ja yritä uudelleen.",
    service_unavailable_title: "Palvelu ei tilapäisesti ole käytettävissä",
    service_unavailable_body: "Fieldlog ei ole tilapäisesti käytettävissä. Yritä hetken kuluttua uudelleen.",
    signed_out_title: "Kirjauduttu ulos Fieldlogista",
    signed_out_body: "Muistikirjan istuntosi on suljettu. Tunnistuspalvelun istunto voi yhä olla aktiivinen tässä selaimessa.",
    deletion_receipt_missing_title: "Poiston tilaa ei löytynyt",
    deletion_receipt_missing_body: "Tästä selaimesta ei löytynyt aktiivista tilin poiston kuittia tai tilan tarkistus on vanhentunut.",
    validation_empty_title: "Anna otsikko.",
    validation_title_too_long: "Otsikko voi olla enintään 120 merkkiä pitkä.",
    validation_note_too_long: "Muistiinpano voi olla enintään 2000 merkkiä pitkä.",
    validation_invalid_latitude: "Leveysasteen on oltava välillä -90 ja 90 astetta.",
    validation_invalid_longitude: "Pituusasteen on oltava välillä -180 ja 180 astetta.",
    validation_invalid_characters: "Teksti ei saa sisältää NUL-ohjausmerkkejä.",
    validation_invalid_observed_at: "Havaintoajan pitää olla vuoden 1900 jälkeen eikä tulevaisuudessa.",
    field_observed_at: "Havaittu",
    field_observed_at_hint: "Milloin näit sen, paikallista aikaa.",
    validation_invalid_photo_list: "Merkinnässä voi olla enintään 4 eri kuvaa.",
    validation_invalid_tag: "Tunnisteen on oltava 1–32 merkkiä pitkä eikä siinä saa olla pilkkuja.",
    field_tags: "Tunnisteet (valinnainen)",
    field_tags_hint: "Erota tunnisteet pilkuilla, enintään 10.",
    remove_tag: "Poista tunniste",
    tag_filter_label: "Tunniste",
    tag_filter_all: "Kaikki tunnisteet",
    validation_too_many_tags: "Merkinnässä voi olla enintään 10 tunnistetta.",
};

/// Static translated UI copy for a supported web language.
pub struct Copy {
    pub skip_to_content: &'static str,
    pub nav_main_label: &'static str,
    pub nav_footer_label: &'static str,
    pub nav_notes: &'static str,
    pub nav_account: &'static str,
    pub nav_about: &'static str,
    pub preview_local: &'static str,
    pub preview_read_only: &'static str,
    pub footer_notebook: &'static str,
    pub footer_privacy: &'static str,
    pub footer_terms: &'static str,
    pub footer_support: &'static str,
    pub language_label: &'static str,
    pub theme_switch_dark: &'static str,
    pub theme_switch_light: &'static str,
    pub eyebrow_journal: &'static str,
    pub notes_page_title: &'static str,
    pub notes_heading: &'static str,
    pub notes_signed_in_intro: &'static str,
    pub notes_preview_intro: &'static str,
    pub notes_noscript_link: &'static str,
    pub notes_noscript_suffix: &'static str,
    pub search_label: &'static str,
    pub search_placeholder: &'static str,
    pub search_button: &'static str,
    pub refresh_notes: &'static str,
    pub search_clear: &'static str,
    pub searching: &'static str,
    pub search_error: &'static str,
    pub pagination_error: &'static str,
    pub session_expired_error: &'static str,
    pub badge_photo: &'static str,
    pub badge_audio: &'static str,
    pub badge_location: &'static str,
    pub open_on_map: &'static str,
    /// Link from a note to its place on the notes map.
    pub show_on_map: &'static str,
    /// Link from the note list to the notes map.
    pub map_link: &'static str,
    /// Label of the menu that downloads the notes as a file.
    pub export_menu: &'static str,
    /// Export menu item for a GeoJSON file.
    pub export_geojson: &'static str,
    /// Export menu item for a GPX file.
    pub export_gpx: &'static str,
    /// Export menu item for a CSV file.
    pub export_csv: &'static str,
    /// Browser title of the notes map.
    pub map_page_title: &'static str,
    /// Heading of the notes map.
    pub map_heading: &'static str,
    /// Introduction of the notes map, which names the tile provider the page contacts.
    pub map_intro: &'static str,
    /// Notes map text when no note has a location.
    pub map_empty: &'static str,
    /// Accessible name of the map region.
    pub map_label: &'static str,
    /// Credit for the map tiles.
    pub map_attribution: &'static str,
    /// Heading of the coordinate list below the map.
    pub located_notes: &'static str,
    pub coordinates_copy_action: &'static str,
    pub coordinates_copied: &'static str,
    pub download_photo: &'static str,
    pub audio_clip: &'static str,
    pub download_audio: &'static str,
    pub audio_unsupported: &'static str,
    pub view_full_photo: &'static str,
    pub close_photo: &'static str,
    pub empty_search_prefix: &'static str,
    pub empty_search_clear: &'static str,
    pub empty_notebook: &'static str,
    pub older_notes: &'static str,
    pub back_to_newest: &'static str,
    pub more_notes: &'static str,
    pub filter_label: &'static str,
    pub filter_all: &'static str,
    pub filter_photo: &'static str,
    pub filter_location: &'static str,
    pub sort_label: &'static str,
    pub sort_newest: &'static str,
    pub sort_oldest: &'static str,
    pub sort_title: &'static str,
    pub section_today: &'static str,
    pub section_yesterday: &'static str,
    pub section_this_week: &'static str,
    pub month_names: [&'static str; 12],
    pub share_note: &'static str,
    pub share_copied: &'static str,
    pub new_note: &'static str,
    pub new_note_page_title: &'static str,
    pub new_note_heading: &'static str,
    pub save_note: &'static str,
    pub field_photo: &'static str,
    pub field_photo_hint: &'static str,
    pub photo_preparing: &'static str,
    pub photo_ready: &'static str,
    pub photo_prepare_error: &'static str,
    pub photo_too_large_error: &'static str,
    pub photo_preview_alt: &'static str,
    pub remove_photo: &'static str,
    pub current_photos: &'static str,
    pub add_photos: &'static str,
    pub keep_photo: &'static str,
    pub remove_audio: &'static str,
    pub field_location: &'static str,
    pub add_current_location: &'static str,
    pub remove_location: &'static str,
    pub location_requesting: &'static str,
    pub decimal_separator: &'static str,
    pub location_denied: &'static str,
    pub location_unavailable: &'static str,
    pub validation_invalid_photo: &'static str,
    pub validation_photo_too_large: &'static str,
    pub validation_upload_unavailable: &'static str,
    pub stale_form_error: &'static str,
    pub already_saved_error: &'static str,
    pub note_page_title: &'static str,
    pub all_notes_link: &'static str,
    pub photo_alt: &'static str,
    pub saved_coordinates: &'static str,
    pub edit_note: &'static str,
    pub delete_note: &'static str,
    pub refresh_note: &'static str,
    pub delete_note_page_title: &'static str,
    pub delete_note_heading: &'static str,
    pub delete_note_confirm_body: &'static str,
    pub delete_note_confirm_button: &'static str,
    /// Notice on a note form that restored text the browser kept from an earlier visit.
    pub draft_restored: &'static str,
    /// Button that drops restored text and shows the form as the server sent it.
    pub discard_draft: &'static str,
    /// Notice on an edit form that the browser kept text written against an older version of the note.
    pub draft_outdated: &'static str,
    /// Button that puts the text of an older version into the form.
    pub use_draft: &'static str,
    /// Button that drops the text of an older version and keeps the form as it is.
    pub discard_outdated_draft: &'static str,
    /// Banner text before the title of a note that was just deleted.
    pub note_deleted: &'static str,
    /// Button that restores a note that was just deleted.
    pub undo_delete: &'static str,
    pub edit_page_title: &'static str,
    pub back_to_note: &'static str,
    pub edit_heading: &'static str,
    pub conflict_heading: &'static str,
    pub conflict_intro: &'static str,
    pub field_title: &'static str,
    pub field_note: &'static str,
    pub characters_unit: &'static str,
    pub save_over_conflict: &'static str,
    pub keep_saved_version: &'static str,
    pub save_changes: &'static str,
    pub cancel: &'static str,
    pub account_page_title: &'static str,
    pub account_heading: &'static str,
    pub account_profile_heading: &'static str,
    pub account_session_heading: &'static str,
    pub account_manage_profile: &'static str,
    pub account_sign_out_help: &'static str,
    pub account_sign_out: &'static str,
    pub account_delete_heading: &'static str,
    pub account_delete_help: &'static str,
    pub account_delete_verify: &'static str,
    pub provider_page_title: &'static str,
    pub provider_heading: &'static str,
    pub provider_button: &'static str,
    pub deletion_page_title: &'static str,
    pub deletion_heading: &'static str,
    pub deletion_confirm_body: &'static str,
    pub deletion_confirm_button: &'static str,
    pub deletion_pending_body: &'static str,
    pub deletion_check_again: &'static str,
    pub deletion_complete_body: &'static str,
    pub deletion_entry_body: &'static str,
    pub deletion_entry_cta: &'static str,
    pub open_notebook: &'static str,
    pub note_not_found_title: &'static str,
    pub note_not_found_body: &'static str,
    pub notebook_unavailable_title: &'static str,
    #[cfg(feature = "local-dev")]
    pub notebook_unavailable_preview_body: &'static str,
    pub notebook_unavailable_owned_body: &'static str,
    pub quota_reached_title: &'static str,
    pub quota_reached_body: &'static str,
    pub sign_in_busy_title: &'static str,
    pub sign_in_busy_body: &'static str,
    pub sign_in_invalid_title: &'static str,
    pub sign_in_invalid_body: &'static str,
    pub service_unavailable_title: &'static str,
    pub service_unavailable_body: &'static str,
    pub signed_out_title: &'static str,
    pub signed_out_body: &'static str,
    pub deletion_receipt_missing_title: &'static str,
    pub deletion_receipt_missing_body: &'static str,
    pub validation_empty_title: &'static str,
    pub validation_title_too_long: &'static str,
    pub validation_note_too_long: &'static str,
    pub validation_invalid_latitude: &'static str,
    pub validation_invalid_longitude: &'static str,
    pub validation_invalid_characters: &'static str,
    pub validation_invalid_observed_at: &'static str,
    /// Label of the edit form's observation time field.
    pub field_observed_at: &'static str,
    /// Hint below the observation time field.
    pub field_observed_at_hint: &'static str,
    pub validation_invalid_photo_list: &'static str,
    pub validation_invalid_tag: &'static str,
    pub field_tags: &'static str,
    pub field_tags_hint: &'static str,
    pub remove_tag: &'static str,
    pub tag_filter_label: &'static str,
    pub tag_filter_all: &'static str,
    pub validation_too_many_tags: &'static str,
}

/// Web-specific copy catalog and locale formatting methods on [`Language`].
pub trait WebLanguage {
    /// Format an observation timestamp as a calendar date in the viewer's time zone.
    fn format_date(self, timestamp: Timestamp, time_zone: &TimeZone) -> String;

    /// Format WGS84 coordinates using locale-appropriate decimal punctuation.
    fn format_coordinates(self, location: EntryLocation) -> String;

    /// Format the note result count with English or Finnish singular/plural inflection.
    fn format_note_count(self, count: usize) -> String;

    /// Name a list section, such as "Today" or "December 2026".
    fn format_section(self, section: DateSection) -> String;

    /// Format the visible page count, indicating when older pages exist or when viewing an older page.
    fn format_page_count(self, count: usize, has_more: bool, paginated: bool) -> String;

    /// Translate a typed [`ValidationError`] into a user-facing message.
    fn validation_message(self, error: &ValidationError) -> &'static str;

    /// Static copy table for this language.
    fn copy(self) -> &'static Copy;
}

impl WebLanguage for Language {
    fn format_date(self, timestamp: Timestamp, time_zone: &TimeZone) -> String {
        let zoned = timestamp.to_zoned_datetime(time_zone.clone());
        match self {
            Self::En => zoned.strftime("%-d %b %Y").to_string(),
            Self::Fi => zoned.strftime("%-d.%-m.%Y").to_string(),
        }
    }

    fn format_coordinates(self, location: EntryLocation) -> String {
        format!("{:.5}°, {:.5}°", location.latitude, location.longitude).replace('.', self.copy().decimal_separator)
    }

    fn format_section(self, section: DateSection) -> String {
        let copy = self.copy();
        match section {
            DateSection::Today => copy.section_today.to_owned(),
            DateSection::Yesterday => copy.section_yesterday.to_owned(),
            DateSection::ThisWeek => copy.section_this_week.to_owned(),
            DateSection::Month { year, month } => {
                let name = usize::try_from(month)
                    .ok()
                    .and_then(|month| month.checked_sub(1))
                    .and_then(|index| copy.month_names.get(index))
                    .copied()
                    .unwrap_or_default();
                format!("{name} {year}")
            }
        }
    }

    fn format_note_count(self, count: usize) -> String {
        match (self, count) {
            (Self::En, 1) => "1 note".to_owned(),
            (Self::En, _) => format!("{count} notes"),
            (Self::Fi, 1) => "1 merkintä".to_owned(),
            (Self::Fi, _) => format!("{count} merkintää"),
        }
    }

    fn format_page_count(self, count: usize, has_more: bool, paginated: bool) -> String {
        if !has_more && !paginated {
            return self.format_note_count(count);
        }
        match (self, paginated, has_more, count) {
            (Self::En, false, true, 1) => "Showing 1 note (more available)".to_owned(),
            (Self::En, false, true, _) => format!("Showing {count} notes (more available)"),
            (Self::En, true, true, 1) => "Showing 1 older note (more available)".to_owned(),
            (Self::En, true, true, _) => format!("Showing {count} older notes (more available)"),
            (Self::En, true, false, 1) => "Showing 1 older note".to_owned(),
            (Self::En, true, false, _) => format!("Showing {count} older notes"),
            (Self::Fi, false, true, 1) => "Näytetään 1 merkintä (lisää saatavilla)".to_owned(),
            (Self::Fi, false, true, _) => format!("Näytetään {count} merkintää (lisää saatavilla)"),
            (Self::Fi, true, true, 1) => "Näytetään 1 vanhempi merkintä (lisää saatavilla)".to_owned(),
            (Self::Fi, true, true, _) => format!("Näytetään {count} vanhempaa merkintää (lisää saatavilla)"),
            (Self::Fi, true, false, 1) => "Näytetään 1 vanhempi merkintä".to_owned(),
            (Self::Fi, true, false, _) => format!("Näytetään {count} vanhempaa merkintää"),
            (_, false, false, _) => self.format_note_count(count),
        }
    }

    fn validation_message(self, error: &ValidationError) -> &'static str {
        let copy = self.copy();
        match error {
            ValidationError::EmptyTitle => copy.validation_empty_title,
            ValidationError::TitleTooLong => copy.validation_title_too_long,
            ValidationError::NoteTooLong => copy.validation_note_too_long,
            ValidationError::InvalidLatitude => copy.validation_invalid_latitude,
            ValidationError::InvalidLongitude => copy.validation_invalid_longitude,
            ValidationError::InvalidCharacters => copy.validation_invalid_characters,
            ValidationError::InvalidObservedAt => copy.validation_invalid_observed_at,
            ValidationError::InvalidPhotoList => copy.validation_invalid_photo_list,
            ValidationError::InvalidTag => copy.validation_invalid_tag,
            ValidationError::TooManyTags => copy.validation_too_many_tags,
        }
    }

    fn copy(self) -> &'static Copy {
        match self {
            Self::En => &EN_COPY,
            Self::Fi => &FI_COPY,
        }
    }
}

/// The viewer's time zone from the `fieldlog-tz` cookie, or UTC when the cookie is missing or names no known zone.
#[must_use]
pub fn viewer_time_zone(headers: &HeaderMap) -> TimeZone {
    cookie_pairs(headers)
        .find(|(name, _)| *name == TIME_ZONE_COOKIE)
        .map(|(_, value)| value)
        .filter(|name| {
            name.len() <= MAX_TIME_ZONE_NAME
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-' | b'+'))
        })
        .and_then(|name| tz::db().get(name).ok())
        .unwrap_or(TimeZone::UTC)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderValue, header};

    use super::*;

    #[test]
    fn formats_dates_coordinates_and_plurals_by_language() {
        let observed: Timestamp = "2026-10-04T09:15:00Z".parse().unwrap();
        let location = EntryLocation {
            latitude: 60.125,
            longitude: 24.9375,
        };
        assert_eq!(Language::En.format_date(observed, &TimeZone::UTC), "4 Oct 2026");
        assert_eq!(Language::Fi.format_date(observed, &TimeZone::UTC), "4.10.2026");
        assert_eq!(
            Language::En.format_page_count(50, true, false),
            "Showing 50 notes (more available)"
        );
        assert_eq!(
            Language::En.format_page_count(12, false, true),
            "Showing 12 older notes"
        );
        assert_eq!(
            Language::Fi.format_page_count(50, true, false),
            "Näytetään 50 merkintää (lisää saatavilla)"
        );
        assert_eq!(
            Language::Fi.format_page_count(1, false, true),
            "Näytetään 1 vanhempi merkintä"
        );
        assert_eq!(Language::En.format_coordinates(location), "60.12500°, 24.93750°");
        assert_eq!(Language::Fi.format_coordinates(location), "60,12500°, 24,93750°");
        assert_eq!(Language::En.format_section(DateSection::ThisWeek), "This week");
        assert_eq!(
            Language::En.format_section(DateSection::Month { year: 2026, month: 12 }),
            "December 2026"
        );
        assert_eq!(
            Language::Fi.format_section(DateSection::Month { year: 2027, month: 1 }),
            "tammikuu 2027"
        );
        assert_eq!(Language::En.format_note_count(0), "0 notes");
        assert_eq!(Language::En.format_note_count(1), "1 note");
        assert_eq!(Language::En.format_note_count(2), "2 notes");
        assert_eq!(Language::Fi.format_note_count(0), "0 merkintää");
        assert_eq!(Language::Fi.format_note_count(1), "1 merkintä");
        assert_eq!(Language::Fi.format_note_count(2), "2 merkintää");
    }

    #[test]
    fn dates_use_the_viewer_time_zone_from_the_cookie() {
        let late_evening: Timestamp = "2026-12-04T23:30:00Z".parse().unwrap();
        let headers_with = |cookie: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
            headers
        };
        let helsinki = viewer_time_zone(&headers_with("fieldlog-lang=en; fieldlog-tz=Europe/Helsinki"));
        assert_eq!(Language::En.format_date(late_evening, &helsinki), "5 Dec 2026");
        assert_eq!(Language::Fi.format_date(late_evening, &helsinki), "5.12.2026");
        for unknown in ["fieldlog-tz=Mars/Olympus", "fieldlog-tz=../etc/passwd", "other=1"] {
            let zone = viewer_time_zone(&headers_with(unknown));
            assert_eq!(Language::En.format_date(late_evening, &zone), "4 Dec 2026", "{unknown}");
        }
        assert_eq!(viewer_time_zone(&HeaderMap::new()), TimeZone::UTC);
    }
}
