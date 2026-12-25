//! Interface texts.
//!
//! In Python this was a dict of dicts, and every access (`LANGUAGES[code][key]`)
//! could raise a `KeyError` at runtime. In fact, `_retranslate_ui` once missed
//! the settings button's text. Here every text is a struct field: a missing
//! field is a compile error.
//!
//! Thanks to immediate mode there's no `_retranslate_ui()` step either — when
//! the language changes, the next frame already reads the new [`Strings`].

use std::fmt::Display;

use crate::core::OpError;
use crate::core::error::as_gb;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Tr,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Tr, Lang::En];

    /// The code stored in the configuration.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Lang::Tr => "tr",
            Lang::En => "en",
        }
    }

    /// The name shown in the language selector.
    #[must_use]
    pub fn display(self) -> &'static str {
        match self {
            Lang::Tr => "Türkçe",
            Lang::En => "English",
        }
    }

    /// An unknown code falls back to the default — Python does the same.
    #[must_use]
    pub fn from_code(code: &str) -> Lang {
        Lang::ALL
            .into_iter()
            .find(|lang| lang.code() == code)
            .unwrap_or_default()
    }

    #[must_use]
    pub fn strings(self) -> &'static Strings {
        match self {
            Lang::Tr => &TR,
            Lang::En => &EN,
        }
    }

    /// The text shown to the user for `error`.
    ///
    /// `OpError`'s own `Display` is the English log message; it never reaches
    /// the window. An I/O error is the exception: it is shown as the path plus
    /// the operating system's own explanation, which is the useful part.
    #[must_use]
    pub fn describe_error(self, error: &OpError) -> String {
        let strings = self.strings();
        match error {
            OpError::Cancelled => strings.cancelled.to_string(),
            OpError::Io { path, source } => format!("{}: {source}", path.display()),
            OpError::Zip(_) => strings.error_zip.to_string(),
            OpError::EmptyArchive => strings.error_empty_archive.to_string(),
            OpError::TooLarge { actual, limit } => fill1(
                &fill1(strings.error_too_large, as_gb(*actual)),
                as_gb(*limit),
            ),
            OpError::ExtractionExceededLimit { limit } => {
                fill1(strings.error_limit_exceeded, as_gb(*limit))
            }
            OpError::Conflicts(names) => {
                format!("{}\n\n{}", strings.import_exists, names.join("\n"))
            }
            OpError::UnsafePath(name) => fill1(strings.error_unsafe_path, format!("{name:?}")),
            OpError::NoUniqueName { path } => fill1(strings.error_no_unique_name, path.display()),
            OpError::WorkerPanicked(_) | OpError::WorkerDied => {
                strings.error_unexpected.to_string()
            }
        }
    }
}

/// All the texts for a single language.
///
/// Fields containing `{}` are templates; they're filled in with [`fill1`].
///
/// The four `*_error` fields are deliberately placeholder-free: they're a
/// prefix, and the error itself is appended after them. In Python,
/// `export_error` both contained `{}` and was called with `.format("")`, and
/// then had `" - {message}"` appended on top; the result was a text with
/// doubled punctuation, like "an error occurred:  - message".
#[derive(Debug)]
pub struct Strings {
    pub title: &'static str,
    pub map_list: &'static str,
    pub save_list: &'static str,
    pub backup: &'static str,
    pub delete: &'static str,
    pub export: &'static str,
    pub import: &'static str,
    pub backup_success: &'static str,
    pub backup_error: &'static str,
    pub delete_success: &'static str,
    pub delete_error: &'static str,
    pub export_success: &'static str,
    pub export_error: &'static str,
    pub import_success: &'static str,
    pub import_error: &'static str,
    pub delete_confirm: &'static str,
    pub import_exists: &'static str,
    pub import_select: &'static str,
    pub selection_error: &'static str,
    pub saves_missing: &'static str,
    pub settings: &'static str,
    pub settings_title: &'static str,
    pub advanced_settings: &'static str,
    pub custom_save_path_label: &'static str,
    pub custom_save_path_placeholder: &'static str,
    pub custom_save_path_help: &'static str,
    pub backup_list: &'static str,
    pub no_backups: &'static str,
    pub restore: &'static str,
    pub delete_backup: &'static str,
    pub restore_progress: &'static str,
    pub restore_confirm: &'static str,
    pub restore_success: &'static str,
    pub restore_error: &'static str,
    pub delete_backup_confirm: &'static str,
    pub backup_selection_error: &'static str,
    pub auto_backup_label: &'static str,
    pub auto_backup_help: &'static str,
    pub auto_backup_keep_label: &'static str,
    pub auto_backup_done: &'static str,
    /// Marks an automatic backup in the history list.
    pub auto_backup_tag: &'static str,
    pub ui_scale_label: &'static str,
    pub ui_scale_auto: &'static str,
    pub ui_scale_help: &'static str,
    pub select_folder: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub close: &'static str,
    pub open_folder: &'static str,
    pub path_not_found: &'static str,
    pub open_failed: &'static str,
    pub error: &'static str,
    pub settings_save_failed: &'static str,
    pub backup_progress: &'static str,
    pub delete_progress: &'static str,
    pub export_progress: &'static str,
    pub import_progress: &'static str,
    pub cancelled: &'static str,
    pub confirm_yes: &'static str,
    pub confirm_no: &'static str,
    pub error_zip: &'static str,
    pub error_empty_archive: &'static str,
    pub error_too_large: &'static str,
    pub error_limit_exceeded: &'static str,
    pub error_unsafe_path: &'static str,
    pub error_no_unique_name: &'static str,
    pub error_unexpected: &'static str,
}

pub static TR: Strings = Strings {
    title: "7 Days To Die Save Yedekleme Aracı",
    map_list: "Map Listesi",
    save_list: "Save Listesi",
    backup: "Yedekle",
    delete: "Sil",
    export: "Dışa Aktar",
    import: "İçe Aktar",
    backup_success: "Yedekleme başarılı",
    backup_error: "Yedekleme sırasında bir hata oluştu",
    delete_success: "Silme başarılı",
    delete_error: "Silme sırasında bir hata oluştu",
    export_success: "Dışa aktarma tamamlandı: {}",
    export_error: "Dışa aktarma sırasında hata oluştu",
    import_success: "İçe aktarma tamamlandı.",
    import_error: "İçe aktarma sırasında hata oluştu",
    delete_confirm: "'{}' dosyasını silmek istediğinize emin misiniz?",
    import_exists: "Aynı isimde bir save zaten var!",
    import_select: "Zip dosyası seç",
    selection_error: "Lütfen bir map ve save seçin.",
    saves_missing: "Save klasörü bulunamadı!\n\nOlası nedenler:\n• 7 Days to Die oyunu yüklü olmayabilir\n• Oyunu henüz hiç oynamamış olabilirsiniz\n• Save dosyalarınız farklı bir konumda olabilir\n\nAranan konum:\n{}",
    settings: "⚙",
    settings_title: "Ayarlar",
    advanced_settings: "Gelişmiş Ayarlar",
    custom_save_path_label: "Özel Save Dosyası Konumu (İsteğe Bağlı):",
    custom_save_path_placeholder: "Otomatik algılama için boş bırakın",
    custom_save_path_help: "Not: Bu ayar sadece oyun save dosyalarını otomatik bulamazsa kullanılmalıdır.",
    backup_list: "Yedek Geçmişi",
    no_backups: "Bu save'in yedeği yok",
    restore: "Geri Yükle",
    delete_backup: "Yedeği Sil",
    restore_progress: "Yedek geri yükleniyor...",
    restore_confirm: "'{}' yedeği geri yüklenecek.\n\nSave'in şu anki hâli silinmiyor: yeni bir yedeğe dönüştürülüyor, dolayısıyla bu işlemden geri dönebilirsiniz.\n\nDevam edilsin mi?",
    restore_success: "Yedek geri yüklendi. Save'in önceki hâli geçmişte yeni bir kayıt olarak duruyor.",
    restore_error: "Geri yükleme başarısız:",
    delete_backup_confirm: "'{}' yedeği kalıcı olarak silinecek. Devam edilsin mi?",
    backup_selection_error: "Lütfen geçmişten bir yedek seçin!",
    auto_backup_label: "Otomatik yedekleme (dakika)",
    auto_backup_help: "0 = kapalı. Seçili save, uygulama açıkken bu aralıkla yedeklenir; elle başlattığınız bir işlem sürerken tur atlanır ve pencere açılmaz. Sınırı aşan en eski otomatik yedekler silinir (0 = sınırsız); elle aldığınız yedeklere dokunulmaz.",
    auto_backup_keep_label: "Saklanacak otomatik yedek",
    auto_backup_done: "Otomatik yedek alındı ({})",
    auto_backup_tag: "otomatik",
    ui_scale_label: "Arayüz ölçeği",
    ui_scale_auto: "Otomatik",
    ui_scale_help: "Arayüz ekranınızda küçük görünüyorsa bu değeri artırın. Ctrl ve +/- tuşları da çalışır; buradaki değer kalıcıdır.",
    select_folder: "Klasör Seç",
    save: "Kaydet",
    cancel: "İptal",
    close: "Kapat",
    open_folder: "Klasörü Aç",
    path_not_found: "Klasör bulunamadı: {}",
    open_failed: "Klasör açılamadı: {}",
    error: "Hata",
    settings_save_failed: "Ayarlar kaydedilemedi. Ayrıntılar için günlük dosyasına bakın.",
    backup_progress: "Yedekleniyor...",
    delete_progress: "Siliniyor...",
    export_progress: "Dışa aktarılıyor...",
    import_progress: "İçe aktarılıyor...",
    cancelled: "İşlem iptal edildi.",
    confirm_yes: "Evet",
    confirm_no: "Hayır",
    error_zip: "Arşiv okunamadı: dosya bozuk olabilir ya da deflate dışında bir yöntemle sıkıştırılmış. Ayrıntılar günlük dosyasında.",
    error_empty_archive: "Arşiv boş.",
    error_too_large: "Arşiv {} GB'a açılıyor, {} GB sınırının üzerinde.",
    error_limit_exceeded: "Arşiv bildirdiğinden büyük: {} GB sınırı çıkarma sırasında aşıldı.",
    error_unsafe_path: "Arşivde güvenli olmayan bir yol var: {}",
    error_no_unique_name: "{} için boş bir isim bulunamadı.",
    error_unexpected: "İşlem beklenmedik şekilde sonlandı. Ayrıntılar günlük dosyasında.",
};

pub static EN: Strings = Strings {
    title: "7 Days To Die Save Backup Tool",
    map_list: "Map List",
    save_list: "Save List",
    backup: "Backup",
    delete: "Delete",
    export: "Export",
    import: "Import",
    backup_success: "Backup successful",
    backup_error: "An error occurred during backup",
    delete_success: "Delete successful",
    delete_error: "An error occurred during delete",
    export_success: "Export completed: {}",
    export_error: "An error occurred during export",
    import_success: "Import completed.",
    import_error: "An error occurred during import",
    delete_confirm: "Are you sure you want to delete '{}' save?",
    import_exists: "A save with the same name already exists!",
    import_select: "Select zip file",
    selection_error: "Please select a map and save.",
    saves_missing: "Save folder not found!\n\nPossible reasons:\n• 7 Days to Die may not be installed\n• You may not have played the game yet\n• Your save files may be in a different location\n\nSearched location:\n{}",
    settings: "⚙",
    settings_title: "Settings",
    advanced_settings: "Advanced Settings",
    custom_save_path_label: "Custom Save Folder Location (Optional):",
    custom_save_path_placeholder: "Leave empty for auto-detection",
    custom_save_path_help: "Note: Use this setting only if the game cannot automatically find save files.",
    backup_list: "Backup History",
    no_backups: "This save has no backups",
    restore: "Restore",
    delete_backup: "Delete Backup",
    restore_progress: "Restoring backup...",
    restore_confirm: "The backup '{}' will be restored.\n\nThe save's current state is not deleted: it becomes a new backup, so you can undo this.\n\nContinue?",
    restore_success: "Backup restored. The save's previous state is kept as a new entry in the history.",
    restore_error: "Restore failed:",
    delete_backup_confirm: "The backup '{}' will be permanently deleted. Continue?",
    backup_selection_error: "Please select a backup from the history!",
    auto_backup_label: "Automatic backup (minutes)",
    auto_backup_help: "0 = off. The selected save is backed up at this interval while the app is open; a round is skipped while an operation you started is running, and no window opens. The oldest automatic backups beyond the limit are deleted (0 = no limit); backups you take yourself are never touched.",
    auto_backup_keep_label: "Automatic backups to keep",
    auto_backup_done: "Automatic backup taken ({})",
    auto_backup_tag: "automatic",
    ui_scale_label: "Interface scale",
    ui_scale_auto: "Automatic",
    ui_scale_help: "Increase this if the interface looks small on your display. Ctrl and +/- work too; this value is the one that persists.",
    select_folder: "Select Folder",
    save: "Save",
    cancel: "Cancel",
    close: "Close",
    open_folder: "Open Folder",
    path_not_found: "Folder not found: {}",
    open_failed: "Failed to open folder: {}",
    error: "Error",
    settings_save_failed: "Could not save settings. See the log file for details.",
    backup_progress: "Backing up...",
    delete_progress: "Deleting...",
    export_progress: "Exporting...",
    import_progress: "Importing...",
    cancelled: "Operation cancelled.",
    confirm_yes: "Yes",
    confirm_no: "No",
    error_zip: "The archive could not be read: the file may be damaged or compressed with a method other than deflate. See the log file for details.",
    error_empty_archive: "The archive is empty.",
    error_too_large: "The archive extracts to {} GB, over the {} GB limit.",
    error_limit_exceeded: "The archive is larger than it declares: the {} GB limit was exceeded during extraction.",
    error_unsafe_path: "The archive contains an unsafe path: {}",
    error_no_unique_name: "No free name found for {}.",
    error_unexpected: "The operation ended unexpectedly. See the log file for details.",
};

/// Puts `value` in place of the first `{}` in the template — the equivalent of
/// Python's `str.format(arg)`.
///
/// If the template has no `{}`, the text is returned unchanged: rather than
/// corrupting the text shown to the user, a missing placeholder is silently
/// ignored.
pub fn fill1(template: &str, value: impl Display) -> String {
    match template.find("{}") {
        Some(index) => format!("{}{}{}", &template[..index], value, &template[index + 2..]),
        None => template.to_string(),
    }
}

#[cfg(test)]
impl Strings {
    /// (name, value) pairs so tests can walk every field individually.
    ///
    /// `pub(crate)`: the `ui::theme` tests also go through here to verify that
    /// every glyph is covered by the loaded fonts.
    pub(crate) fn fields(&self) -> Vec<(&'static str, &'static str)> {
        vec![
            ("title", self.title),
            ("map_list", self.map_list),
            ("save_list", self.save_list),
            ("backup", self.backup),
            ("delete", self.delete),
            ("export", self.export),
            ("import", self.import),
            ("backup_success", self.backup_success),
            ("backup_error", self.backup_error),
            ("delete_success", self.delete_success),
            ("delete_error", self.delete_error),
            ("export_success", self.export_success),
            ("export_error", self.export_error),
            ("import_success", self.import_success),
            ("import_error", self.import_error),
            ("delete_confirm", self.delete_confirm),
            ("import_exists", self.import_exists),
            ("import_select", self.import_select),
            ("selection_error", self.selection_error),
            ("saves_missing", self.saves_missing),
            ("settings", self.settings),
            ("settings_title", self.settings_title),
            ("backup_list", self.backup_list),
            ("no_backups", self.no_backups),
            ("restore", self.restore),
            ("delete_backup", self.delete_backup),
            ("restore_progress", self.restore_progress),
            ("restore_confirm", self.restore_confirm),
            ("restore_success", self.restore_success),
            ("restore_error", self.restore_error),
            ("delete_backup_confirm", self.delete_backup_confirm),
            ("backup_selection_error", self.backup_selection_error),
            ("auto_backup_label", self.auto_backup_label),
            ("auto_backup_help", self.auto_backup_help),
            ("auto_backup_keep_label", self.auto_backup_keep_label),
            ("auto_backup_done", self.auto_backup_done),
            ("auto_backup_tag", self.auto_backup_tag),
            ("ui_scale_label", self.ui_scale_label),
            ("ui_scale_auto", self.ui_scale_auto),
            ("ui_scale_help", self.ui_scale_help),
            ("advanced_settings", self.advanced_settings),
            ("custom_save_path_label", self.custom_save_path_label),
            (
                "custom_save_path_placeholder",
                self.custom_save_path_placeholder,
            ),
            ("custom_save_path_help", self.custom_save_path_help),
            ("select_folder", self.select_folder),
            ("save", self.save),
            ("cancel", self.cancel),
            ("close", self.close),
            ("open_folder", self.open_folder),
            ("path_not_found", self.path_not_found),
            ("open_failed", self.open_failed),
            ("error", self.error),
            ("settings_save_failed", self.settings_save_failed),
            ("backup_progress", self.backup_progress),
            ("delete_progress", self.delete_progress),
            ("export_progress", self.export_progress),
            ("import_progress", self.import_progress),
            ("cancelled", self.cancelled),
            ("confirm_yes", self.confirm_yes),
            ("confirm_no", self.confirm_no),
            ("error_zip", self.error_zip),
            ("error_empty_archive", self.error_empty_archive),
            ("error_too_large", self.error_too_large),
            ("error_limit_exceeded", self.error_limit_exceeded),
            ("error_unsafe_path", self.error_unsafe_path),
            ("error_no_unique_name", self.error_no_unique_name),
            ("error_unexpected", self.error_unexpected),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_string_is_empty() {
        for lang in Lang::ALL {
            for (name, value) in lang.strings().fields() {
                assert!(!value.trim().is_empty(), "{}.{name} is empty", lang.code());
            }
        }
    }

    #[test]
    fn placeholders_match_across_languages() {
        // Having `{}` in one language but not the other means the path/name
        // never appears at all in that language. Python had nothing to catch this.
        for ((name, turkish), (_, english)) in TR.fields().into_iter().zip(EN.fields()) {
            assert_eq!(
                turkish.matches("{}").count(),
                english.matches("{}").count(),
                "placeholder count differs in '{name}'"
            );
        }
    }

    #[test]
    fn errors_are_described_in_the_chosen_language() {
        // The core's messages used to be Turkish and went to the window as
        // they were, so the English interface showed Turkish errors.
        assert_eq!(
            Lang::En.describe_error(&OpError::EmptyArchive),
            EN.error_empty_archive
        );
        assert_eq!(
            Lang::Tr.describe_error(&OpError::EmptyArchive),
            TR.error_empty_archive
        );
        let too_large = OpError::TooLarge {
            actual: 25 * 1024_u64.pow(3),
            limit: 20 * 1024_u64.pow(3),
        };
        assert_eq!(
            Lang::Tr.describe_error(&too_large),
            "Arşiv 25.0 GB'a açılıyor, 20.0 GB sınırının üzerinde."
        );
    }

    #[test]
    fn a_crash_is_described_without_its_internal_message() {
        let error = OpError::WorkerPanicked("index out of bounds".to_string());
        for lang in Lang::ALL {
            assert!(!lang.describe_error(&error).contains("index out of bounds"));
        }
    }

    #[test]
    fn language_codes_round_trip() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_code(lang.code()), lang);
        }
    }

    #[test]
    fn an_unknown_code_falls_back_to_the_default() {
        assert_eq!(Lang::from_code("de"), Lang::default());
        assert_eq!(Lang::from_code(""), Lang::default());
    }

    #[test]
    fn fill1_substitutes_the_first_placeholder() {
        assert_eq!(
            fill1("Tamamlandı: {}", "/tmp/a.zip"),
            "Tamamlandı: /tmp/a.zip"
        );
        assert_eq!(fill1("'{}' silinsin mi?", "SaveA"), "'SaveA' silinsin mi?");
    }

    #[test]
    fn fill1_leaves_a_template_without_a_placeholder_alone() {
        assert_eq!(
            fill1("Yedekleme başarılı", "yok sayılır"),
            "Yedekleme başarılı"
        );
    }

    #[test]
    fn fill1_handles_multibyte_text_around_the_placeholder() {
        // Slice boundaries are byte-indexed; there must be no panic on Turkish characters.
        assert_eq!(fill1("Şğüöç {} İçerik", "X"), "Şğüöç X İçerik");
    }
}
