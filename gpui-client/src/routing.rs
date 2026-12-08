//! Окно «Настройки»: исключения из туннеля и подробный журнал Xray.
//! Порт диалога #bypass-modal из Tauri-клиента: те же тексты и поведение.
//! Все обращения к vpn_core (файлы, геобазы, помощник) идут в фоне, а не в UI-потоке.

use super::{ghost, ACCENT, BG, ERR, LINE, MUTED, OK, SURFACE, SURFACE_HOVER, TEXT};
use gpui::{div, hsla, prelude::*, px, rgb, Context, FocusHandle, KeyDownEvent, Stateful, Window};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use vpn_core::profile::Bypass;

/// Столько совпадений показываем под полем поиска; дальше просим уточнить запрос.
const GEO_LIMIT: usize = 40;
/// Фон полей и плашек (тот же, что у кнопок «Серверы» в main.rs).
const FIELD: u32 = 0x0a1930;
/// Фон активной плашки выбора типа списка.
const ACTIVE: u32 = 0x1f3a66;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Site,
    Ip,
}

impl Kind {
    fn prefix(self) -> &'static str {
        match self {
            Kind::Site => "geosite",
            Kind::Ip => "geoip",
        }
    }
}

/// Имена списков из geoip.dat и geosite.dat (в нижнем регистре, по алфавиту).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct GeoLists {
    pub geoip: Vec<String>,
    pub geosite: Vec<String>,
}

impl GeoLists {
    /// Разбор ответа vpn_core::geo_lists: `{"geoip": [...], "geosite": [...]}`.
    pub fn from_json(value: &serde_json::Value) -> Self {
        let names = |key: &str| -> Vec<String> {
            value
                .get(key)
                .and_then(|v| v.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|n| n.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            geoip: names("geoip"),
            geosite: names("geosite"),
        }
    }

    /// false только для `geoip:`/`geosite:`, которых нет в загруженной базе.
    fn knows(&self, entry: &str) -> bool {
        [Kind::Site, Kind::Ip].into_iter().all(|kind| {
            let names = self.names(kind);
            match entry
                .strip_prefix(kind.prefix())
                .and_then(|rest| rest.strip_prefix(':'))
            {
                Some(name) if !names.is_empty() => {
                    let name = name.split('@').next().unwrap_or(name);
                    names.iter().any(|n| n == name.trim_start_matches('!'))
                }
                _ => true,
            }
        })
    }

    fn names(&self, kind: Kind) -> &[String] {
        match kind {
            Kind::Site => &self.geosite,
            Kind::Ip => &self.geoip,
        }
    }
}

/// Склонение слова «запись» как в Tauri-клиенте.
pub fn plural(n: usize) -> &'static str {
    if n % 10 == 1 && n % 100 != 11 {
        "запись"
    } else if matches!(n % 10, 2..=4) && !matches!(n % 100, 12..=14) {
        "записи"
    } else {
        "записей"
    }
}

/// Добавляет исключения из текста: по одному на строку, без пробелов по краям, в нижнем регистре.
/// Пустые строки и уже имеющиеся записи пропускаются. Возвращает число добавленных.
pub fn add_entries(list: &mut Vec<String>, text: &str) -> usize {
    let mut added = 0;
    for line in text.lines() {
        let entry = line.trim().to_lowercase();
        if !entry.is_empty() && !list.contains(&entry) {
            list.push(entry);
            added += 1;
        }
    }
    added
}

/// Предел числа исключений в vpn_core::profile::Bypass::validated.
const MAX_ENTRIES: usize = 200;
const MAX_LIST_BYTES: u64 = 1024 * 1024;

#[derive(Default, Debug, PartialEq)]
pub struct Import {
    pub added: usize,
    pub known: usize,
    pub over_limit: usize,
    pub invalid: Vec<String>,
}

/// Импорт текстового списка: записи через перевод строки, пробел, запятую или `;`, комментарии с `#` и `//`.
/// Из URL берётся имя хоста. Непригодные записи пропускаются и перечисляются, остальные добавляются.
pub fn import_list(list: &mut Vec<String>, text: &str, geo: Option<&GeoLists>) -> Import {
    let mut result = Import::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.starts_with("//") {
            continue;
        }
        let line = line.split('#').next().unwrap_or("");
        for raw in line.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
            if raw.is_empty() {
                continue;
            }
            let host = match raw.split_once("://") {
                Some((_, rest)) => rest.split(['/', '?', ':']).next().unwrap_or(""),
                None => raw,
            };
            let checked = Bypass {
                bittorrent: false,
                entries: vec![host.to_owned()],
            }
            .validated()
            .ok()
            .and_then(|b| b.entries.into_iter().next())
            .filter(|entry| geo.is_none_or(|geo| geo.knows(entry)));
            match checked {
                None => result.invalid.push(raw.chars().take(40).collect()),
                Some(entry) if list.contains(&entry) => result.known += 1,
                Some(_) if list.len() >= MAX_ENTRIES => result.over_limit += 1,
                Some(entry) => {
                    list.push(entry);
                    result.added += 1;
                }
            }
        }
    }
    result
}

impl Import {
    fn message(&self) -> (String, bool) {
        let mut text = format!("Добавлено: {}", self.added);
        if self.known > 0 {
            text += &format!(", уже было: {}", self.known);
        }
        if self.over_limit > 0 {
            text += &format!(
                ", не поместилось: {} (предел {MAX_ENTRIES})",
                self.over_limit
            );
        }
        if !self.invalid.is_empty() {
            let shown: Vec<&str> = self.invalid.iter().take(5).map(String::as_str).collect();
            text += &format!(", пропущено: {} ({})", self.invalid.len(), shown.join(", "));
        }
        if self.added > 0 {
            text += ". Нажмите «Сохранить».";
        }
        (text, self.invalid.is_empty() && self.over_limit == 0)
    }
}

fn read_list(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_LIST_BYTES + 1).read_to_string(&mut text))
        .map_err(|_| "Не удалось прочитать файл: нужен текстовый файл в UTF-8".to_owned())?;
    if text.len() as u64 > MAX_LIST_BYTES {
        return Err("Файл больше 1 МиБ".into());
    }
    Ok(text)
}

/// Списки под поиском: до `GEO_LIMIT` плашек `kind:name`; уже добавленные помечены `true`.
pub struct GeoView {
    pub chips: Vec<(String, bool)>,
    pub note: String,
}

fn geo_view(lists: &GeoLists, kind: Kind, query: &str, entries: &[String]) -> GeoView {
    let all = lists.names(kind);
    if all.is_empty() {
        return GeoView {
            chips: Vec::new(),
            note: "Базы списков в этой сборке нет, их можно вписать вручную.".into(),
        };
    }
    let query = query.trim().to_lowercase();
    let found: Vec<&String> = all
        .iter()
        .filter(|name| query.is_empty() || name.contains(query.as_str()))
        .collect();
    let chips = found
        .iter()
        .take(GEO_LIMIT)
        .map(|name| {
            let entry = format!("{}:{name}", kind.prefix());
            let added = entries.contains(&entry);
            (entry, added)
        })
        .collect();
    let note = if found.len() > GEO_LIMIT {
        format!("Показано {GEO_LIMIT} из {}; уточните поиск.", found.len())
    } else {
        format!(
            "Найдено: {}. Нажмите на список, чтобы добавить.",
            found.len()
        )
    };
    GeoView { chips, note }
}

/// Состояние флажка журнала: (уровень из помощника, текущий выбор). Флажок недоступен (None), если
/// уровень не прочитан или не прочитан файл исключений: иначе «Закрыть» после одной правки журнала
/// перезаписал бы файл значениями по умолчанию.
fn log_state(log: Result<bool, String>, bypass_ok: bool) -> (Option<bool>, bool) {
    match log {
        Ok(verbose) if bypass_ok => (Some(verbose), verbose),
        _ => (None, false),
    }
}

/// Есть ли несохранённые изменения. `saved` — последнее состояние файла, `log_saved` — уровень
/// журнала из помощника (None, если его не удалось прочитать: флажок тогда недоступен).
pub fn is_dirty(
    saved: Option<&Bypass>,
    form: &Bypass,
    log_saved: Option<bool>,
    log_verbose: bool,
) -> bool {
    saved.is_some_and(|s| s != form) || log_saved.is_some_and(|s| s != log_verbose)
}

/// Каталог Resources приложения, где лежат geoip.dat и geosite.dat (как в mac.rs).
fn resources_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(|c| c.join("Resources")))
}

struct Loaded {
    bypass: Result<Bypass, String>,
    log: Result<bool, String>,
    /// None, если списки уже были загружены в этом окне.
    geo: Option<GeoLists>,
}

/// Чтение настроек, уровня журнала и списков. Выполняется вне UI-потока.
fn load_settings(dir: Option<PathBuf>, need_geo: bool) -> Loaded {
    let geo = need_geo.then(|| {
        dir.as_deref()
            .and_then(|dir| vpn_core::geo_lists(dir).ok())
            .map(|value| GeoLists::from_json(&value))
            .unwrap_or_default()
    });
    Loaded {
        bypass: vpn_core::read_bypass(),
        log: vpn_core::helper::log_level().map(|level| level == "info"),
        geo,
    }
}

struct SaveOutcome {
    bypass: Result<Bypass, String>,
    /// None, если уровень журнала не менялся или исключения не сохранились.
    log: Option<Result<(), String>>,
}

/// Проверка и запись исключений, затем уровня журнала. Выполняется вне UI-потока.
fn save_settings(form: Bypass, dir: Option<PathBuf>, log_verbose: Option<bool>) -> SaveOutcome {
    let bypass = (|| -> Result<Bypass, String> {
        let bypass = form.validated()?;
        if let Some(dir) = &dir {
            vpn_core::check_geo_entries(&bypass.entries, dir)?;
        }
        vpn_core::write_bypass(bypass)
    })();
    let log = match (&bypass, log_verbose) {
        (Ok(_), Some(verbose)) => Some(
            vpn_core::helper::set_log_level(if verbose { "info" } else { "warning" }).map(|_| ()),
        ),
        _ => None,
    };
    SaveOutcome { bypass, log }
}

pub struct Routing {
    focus: FocusHandle,
    vpn_status: Arc<Mutex<Option<bool>>>,
    open: bool,
    /// Идёт чтение настроек: править и сохранять пока нельзя.
    loading: bool,
    saving: bool,
    bittorrent: bool,
    entries: Vec<String>,
    /// Состояние файла исключений, с которым сравниваем форму; нет несохранённых правок, пока None.
    saved: Option<Bypass>,
    input: String,
    kind: Kind,
    geo: Option<GeoLists>,
    log_saved: Option<bool>,
    log_verbose: bool,
    /// Текст статуса и признак успеха (зелёный или красный).
    status: Option<(String, bool)>,
    help_open: bool,
}

impl Routing {
    pub fn new(vpn_status: Arc<Mutex<Option<bool>>>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            vpn_status,
            open: false,
            loading: false,
            saving: false,
            bittorrent: true,
            entries: Vec::new(),
            saved: None,
            input: String::new(),
            kind: Kind::Site,
            geo: None,
            log_saved: None,
            log_verbose: false,
            status: None,
            help_open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Открывает окно и перечитывает настройки из файла.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.loading = true;
        self.saving = false;
        self.bittorrent = true;
        self.entries.clear();
        self.saved = None;
        self.input.clear();
        self.log_saved = None;
        self.log_verbose = false;
        self.status = None;
        self.help_open = false;
        window.focus(&self.focus);

        let dir = resources_dir();
        let need_geo = self.geo.is_none();
        let task = cx.background_spawn(async move { load_settings(dir, need_geo) });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            this.update(cx, |this, cx| this.apply_loaded(loaded, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply_loaded(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        let bypass_failed = loaded.bypass.is_err();
        match loaded.bypass {
            Ok(bypass) => {
                self.bittorrent = bypass.bittorrent;
                self.entries = bypass.entries.clone();
                self.saved = Some(bypass);
            }
            Err(error) => {
                // Файл не прочитан: форма остаётся настройками по умолчанию, и «Закрыть» без правок
                // ничего не записывает. Сохранить можно явно, как в Tauri-клиенте.
                let default = Bypass::default();
                self.bittorrent = default.bittorrent;
                self.entries.clear();
                self.saved = Some(default);
                self.status = Some((format!("Не удалось загрузить настройки: {error}"), false));
            }
        }
        (self.log_saved, self.log_verbose) = log_state(loaded.log, !bypass_failed);
        if let Some(geo) = loaded.geo {
            self.geo = Some(geo);
        }
        self.loading = false;
        cx.notify();
    }

    fn editable(&self) -> bool {
        !self.loading && !self.saving
    }

    fn form(&self) -> Bypass {
        Bypass {
            bittorrent: self.bittorrent,
            entries: self.entries.clone(),
        }
    }

    fn dirty(&self) -> bool {
        is_dirty(
            self.saved.as_ref(),
            &self.form(),
            self.log_saved,
            self.log_verbose,
        )
    }

    fn add(&mut self, text: &str) {
        if add_entries(&mut self.entries, text) > 0 {
            self.status = None;
        }
    }

    fn import(&mut self, text: Result<String, String>, cx: &mut Context<Self>) {
        if !self.open || !self.editable() {
            return;
        }
        self.status = Some(match text {
            Ok(text) => import_list(&mut self.entries, &text, self.geo.as_ref()).message(),
            Err(error) => (error, false),
        });
        cx.notify();
    }

    /// Весь список в буфер, по записи в строке: тот же формат понимает импорт.
    fn copy_all(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let count = self.entries.len();
        self.status = Some(if count == 0 {
            ("Копировать нечего: список пуст".to_owned(), false)
        } else {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.entries.join("\n")));
            (format!("Скопировано: {count} {}", plural(count)), true)
        });
        cx.notify();
    }

    fn import_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .ok_or_else(|| "В буфере нет текста".to_owned());
        self.import(text, cx);
    }

    fn import_file(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Импортировать".into()),
        });
        cx.spawn(async move |this, cx| {
            let text = match picked.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => cx.background_spawn(async move { read_list(&path) }).await,
                    None => return,
                },
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(_)) => Err("Не удалось открыть выбор файла".to_owned()),
            };
            this.update(cx, |this, cx| this.import(text, cx)).ok();
        })
        .detach();
    }

    fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
            self.status = None;
        }
    }

    /// Клавиши поля ввода: Enter добавляет, Backspace стирает, cmd/ctrl-V вставляет.
    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.platform || keystroke.modifiers.control;
        match keystroke.key.as_str() {
            "enter" => {
                let text = std::mem::take(&mut self.input);
                self.add(&text);
            }
            "backspace" => {
                self.input.pop();
            }
            "v" if command => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if text.contains(['\n', '\r']) {
                        self.add(&text);
                    } else {
                        self.input.push_str(text.trim());
                    }
                }
            }
            _ if command => return,
            _ => {
                if let Some(text) = keystroke.key_char.as_deref() {
                    if !text.chars().any(char::is_control) {
                        self.input.push_str(text);
                    }
                }
            }
        }
        cx.notify();
    }

    /// «Закрыть»: при несохранённых правках сначала сохраняет, закрывает только при успехе.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.dirty() {
            self.save(true, cx);
        } else {
            self.open = false;
            cx.notify();
        }
    }

    fn save(&mut self, close: bool, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.saving = true;
        let form = self.form();
        let dir = resources_dir();
        let log = self
            .log_saved
            .and_then(|saved| (saved != self.log_verbose).then_some(self.log_verbose));
        let task = cx.background_spawn(async move { save_settings(form, dir, log) });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            this.update(cx, |this, cx| this.finish_save(outcome, close, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_save(&mut self, outcome: SaveOutcome, close: bool, cx: &mut Context<Self>) {
        self.saving = false;
        match outcome.bypass {
            Err(error) => self.status = Some((error, false)),
            Ok(bypass) => {
                // Файл записан: дальше сравниваем с его нормализованным содержимым.
                self.bittorrent = bypass.bittorrent;
                self.entries = bypass.entries.clone();
                let count = bypass.entries.len();
                let connected = *self.vpn_status.lock().unwrap() == Some(true);
                let when = if connected {
                    "Переподключитесь, чтобы изменения вступили в силу."
                } else {
                    "Применится при подключении."
                };
                let torrent = if bypass.bittorrent {
                    " + BitTorrent"
                } else {
                    ""
                };
                let message = format!("Сохранено: {count} {}{torrent}. {when}", plural(count));
                self.saved = Some(bypass);
                match outcome.log {
                    Some(Err(error)) => self.status = Some((error, false)),
                    log => {
                        if let Some(Ok(())) = log {
                            self.log_saved = Some(self.log_verbose);
                        }
                        if close {
                            self.open = false;
                        } else {
                            self.status = Some((message, true));
                        }
                    }
                }
            }
        }
        cx.notify();
    }
}

/// Поясняющий текст мелким приглушённым шрифтом.
fn note(text: impl IntoElement) -> gpui::Div {
    div().text_xs().text_color(rgb(MUTED)).child(text)
}

/// Флажок с подписью. Нажатия обрабатывает вызывающий код.
fn checkbox(id: &'static str, checked: bool, label: &'static str) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_start()
        .gap_2()
        .text_xs()
        .cursor_pointer()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .mt(px(1.))
                .size(px(14.))
                .rounded_sm()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(if checked { ACCENT } else { FIELD }))
                .text_color(rgb(BG))
                .child(if checked { "✓" } else { "" }),
        )
        .child(label)
}

/// Кнопка нижней панели: основная (синяя) или второстепенная.
fn action(id: &'static str, label: &'static str, primary: bool) -> Stateful<gpui::Div> {
    let base = div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .child(label);
    if primary {
        base.bg(rgb(ACCENT)).text_color(rgb(BG))
    } else {
        base.text_color(rgb(MUTED))
            .hover(|s| s.bg(rgb(SURFACE_HOVER)).text_color(rgb(TEXT)))
    }
}

/// Переключатель типа списка: «geosite» или «geoip».
fn kind_tab(id: &'static str, label: &'static str, active: bool) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .bg(rgb(if active { ACTIVE } else { FIELD }))
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .child(label)
}

impl Render for Routing {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editable = self.editable();
        let focused = self.focus.is_focused(window);
        let log_enabled = editable && self.log_saved.is_some();
        let geo = self
            .geo
            .as_ref()
            .map(|lists| geo_view(lists, self.kind, &self.input, &self.entries));

        // Без собственной прокрутки: в прокручиваемой колонке такой блок сжимается до нулевой высоты.
        let mut entries = div().flex().flex_wrap().gap_1p5();
        if self.entries.is_empty() {
            entries = entries.child(note("Исключений пока нет."));
        }
        for (i, entry) in self.entries.iter().enumerate() {
            entries = entries.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .rounded_md()
                    .bg(rgb(FIELD))
                    .text_xs()
                    .child(entry.clone())
                    .child(ghost(("routing-remove", i), "✕").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if this.editable() {
                                this.remove(i);
                                cx.notify();
                            }
                        },
                    ))),
            );
        }

        let input_text = if self.input.is_empty() {
            div()
                .text_color(rgb(MUTED))
                .child("example.com, 203.0.113.7, 10.20.0.0/16 или поиск списка")
        } else {
            div().child(self.input.clone())
        };
        let input = div()
            .id("routing-input")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.on_key(event, cx);
            }))
            .on_click(cx.listener(|this, _, window, _| window.focus(&this.focus)))
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .rounded_md()
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { LINE }))
            .text_sm()
            .cursor_text()
            .child(input_text)
            .when(focused, |el| {
                el.child(div().w(px(1.)).h(px(14.)).bg(rgb(ACCENT)))
            });

        let mut chips = div().flex().flex_wrap().gap_1p5();
        if let Some(view) = &geo {
            for (i, (entry, added)) in view.chips.iter().enumerate() {
                let chip = div()
                    .id(("routing-geo", i))
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .bg(rgb(FIELD))
                    .child(entry.clone());
                let chip = if *added {
                    chip.text_color(rgb(MUTED))
                } else {
                    let entry = entry.clone();
                    chip.cursor_pointer()
                        .hover(|s| s.bg(rgb(SURFACE_HOVER)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.editable() {
                                this.add(&entry);
                                cx.notify();
                            }
                        }))
                };
                chips = chips.child(chip);
            }
        }
        let geo_note = geo
            .as_ref()
            .map(|view| view.note.clone())
            .unwrap_or_default();

        let status_line = match (&self.status, self.loading) {
            (Some((text, ok)), _) => div()
                .text_xs()
                .text_color(rgb(if *ok { OK } else { ERR }))
                .child(text.clone()),
            (None, true) => note("Загружаем настройки…"),
            (None, false) => div(),
        };

        let help_label = if self.help_open {
            "▾ Как исключить торрент-клиент целиком"
        } else {
            "▸ Как исключить торрент-клиент целиком"
        };
        let help = self.help_open.then(|| {
            note(
                "Правило выше ловит только нешифрованные рукопожатия, поэтому часть торрент-трафика всё равно пойдёт через VPN. Надёжный способ: в самом клиенте привязать его к физическому интерфейсу, и тогда его трафик вообще не попадает в туннель. В qBittorrent: Настройки → Дополнительно → «Сетевой интерфейс» → ваш интерфейс (обычно en0; узнать его можно командой route -n get default). Transmission для Mac так привязать нельзя.",
            )
        });

        let body = div()
            .id("routing-body")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(note(
                "Не проксировать: этот трафик идёт напрямую, мимо VPN. Изменения применяются при следующем подключении.",
            ))
            .child(
                checkbox(
                    "routing-bittorrent",
                    self.bittorrent,
                    "BitTorrent (распознаётся по протоколу; шифрованные соединения могут не распознаться)",
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.editable() {
                        this.bittorrent = !this.bittorrent;
                        cx.notify();
                    }
                })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        ghost("routing-torrent-help", help_label).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.help_open = !this.help_open;
                                cx.notify();
                            },
                        )),
                    )
                    .children(help),
            )
            .child(note(
                "Свои исключения, по одному в строке: домен (включая поддомены), IP-адрес или подсеть. Знак * заменяет любые символы: *.ru, video*.example.com. Можно списки: geosite:tld-ru, geosite:category-gov-ru, geosite:category-bank-ru, geoip:private. geoip:ru действует только на трафик, у которого не распознан домен.",
            ))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!("Выбрано: {}", self.entries.len())),
            )
            .child(entries)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        ghost("routing-import-file", "Импорт из файла…")
                            .on_click(cx.listener(|this, _, _, cx| this.import_file(cx))),
                    )
                    .child(
                        ghost("routing-import-clipboard", "Импорт из буфера")
                            .on_click(cx.listener(|this, _, _, cx| this.import_clipboard(cx))),
                    )
                    .child(
                        ghost("routing-copy", "Скопировать всё")
                            .on_click(cx.listener(|this, _, _, cx| this.copy_all(cx))),
                    ),
            )
            .child(input)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                kind_tab(
                                    "routing-kind-site",
                                    "geosite (сайты)",
                                    self.kind == Kind::Site,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.kind = Kind::Site;
                                    cx.notify();
                                })),
                            )
                            .child(
                                kind_tab(
                                    "routing-kind-ip",
                                    "geoip (страны, IP)",
                                    self.kind == Kind::Ip,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.kind = Kind::Ip;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(chips)
                    .child(note(geo_note)),
            )
            .child(
                checkbox(
                    "routing-log",
                    self.log_verbose,
                    "Подробный журнал Xray (уровень info). В нём записаны адреса сайтов, поэтому включайте только для диагностики. Применяется при следующем подключении.",
                )
                .when(!log_enabled, |el| el.opacity(0.5).cursor_default())
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.editable() && this.log_saved.is_some() {
                        this.log_verbose = !this.log_verbose;
                        cx.notify();
                    }
                })),
            );

        div()
            .id("routing-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(hsla(0., 0., 0., 0.55))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .w(px(560.))
                    .h_full()
                    .max_h(px(640.))
                    .rounded_xl()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(SURFACE))
                    .text_color(rgb(TEXT))
                    .text_sm()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Настройки"),
                    )
                    .child(body)
                    .child(status_line)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                action("routing-close", "Закрыть", false)
                                    .when(self.saving, |el| el.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                action("routing-save", "Сохранить", true)
                                    .when(!editable, |el| el.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn import_list_keeps_good_entries_and_reports_the_rest() {
        let geo = GeoLists {
            geoip: names(&["ru"]),
            geosite: names(&["tld-ru"]),
        };
        let mut list = names(&["example.com"]);
        let result = import_list(
            &mut list,
            "\u{feff}# comment\n// another\nExample.com, https://a.example.org/path?q=1\r\n10.0.0.0/8; *.example.net # tail\ngeoip:ru geosite:tld-ru geosite:nope\nbad_entry\n",
            Some(&geo),
        );
        assert_eq!(
            list,
            names(&[
                "example.com",
                "a.example.org",
                "10.0.0.0/8",
                "example.net",
                "geoip:ru",
                "geosite:tld-ru"
            ])
        );
        assert_eq!((result.added, result.known, result.over_limit), (5, 1, 0));
        assert_eq!(result.invalid, names(&["geosite:nope", "bad_entry"]));
    }

    #[test]
    fn import_list_stops_at_the_limit() {
        let mut list = Vec::new();
        let text: String = (0..205).map(|i| format!("h{i}.example.com\n")).collect();
        let result = import_list(&mut list, &text, None);
        assert_eq!((list.len(), result.added, result.over_limit), (200, 200, 5));
    }

    #[test]
    fn plural_follows_russian_rules() {
        for (n, word) in [
            (0, "записей"),
            (1, "запись"),
            (2, "записи"),
            (4, "записи"),
            (5, "записей"),
            (11, "записей"),
            (12, "записей"),
            (14, "записей"),
            (21, "запись"),
            (22, "записи"),
            (101, "запись"),
            (111, "записей"),
            (112, "записей"),
        ] {
            assert_eq!(plural(n), word, "n = {n}");
        }
    }

    #[test]
    fn add_entries_splits_lines_and_skips_duplicates() {
        let mut list = names(&["example.com"]);
        let added = add_entries(
            &mut list,
            "  Example.com \n\n203.0.113.7\r\n*.ru\n203.0.113.7\n   ",
        );
        assert_eq!(added, 2);
        assert_eq!(list, names(&["example.com", "203.0.113.7", "*.ru"]));
    }

    #[test]
    fn add_entries_single_line_trims_and_lowercases() {
        let mut list = Vec::new();
        assert_eq!(add_entries(&mut list, "  VIDEO*.Example.com  "), 1);
        assert_eq!(list, names(&["video*.example.com"]));
        assert_eq!(add_entries(&mut list, "   "), 0);
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn geo_lists_parse_from_json() {
        let value = serde_json::json!({"geoip": ["ru", "private"], "geosite": ["google"]});
        let lists = GeoLists::from_json(&value);
        assert_eq!(lists.geoip, names(&["ru", "private"]));
        assert_eq!(lists.geosite, names(&["google"]));
        let empty = GeoLists::from_json(&serde_json::json!({}));
        assert_eq!(empty, GeoLists::default());
    }

    #[test]
    fn geo_view_filters_by_query_and_marks_added() {
        let lists = GeoLists {
            geoip: names(&["private", "ru"]),
            geosite: names(&["google", "tld-ru", "category-bank-ru"]),
        };
        let view = geo_view(&lists, Kind::Site, " RU ", &names(&["geosite:tld-ru"]));
        assert_eq!(
            view.chips,
            vec![
                ("geosite:tld-ru".to_string(), true),
                ("geosite:category-bank-ru".to_string(), false),
            ]
        );
        assert_eq!(view.note, "Найдено: 2. Нажмите на список, чтобы добавить.");

        let ip = geo_view(&lists, Kind::Ip, "", &[]);
        assert_eq!(
            ip.chips,
            vec![
                ("geoip:private".to_string(), false),
                ("geoip:ru".to_string(), false),
            ]
        );
    }

    #[test]
    fn geo_view_limits_chips_and_asks_to_refine() {
        let many: Vec<String> = (0..45).map(|i| format!("list{i:02}")).collect();
        let lists = GeoLists {
            geoip: Vec::new(),
            geosite: many,
        };
        let view = geo_view(&lists, Kind::Site, "", &[]);
        assert_eq!(view.chips.len(), GEO_LIMIT);
        assert_eq!(view.note, "Показано 40 из 45; уточните поиск.");
    }

    #[test]
    fn geo_view_without_databases_explains_manual_entry() {
        let view = geo_view(&GeoLists::default(), Kind::Ip, "ru", &[]);
        assert!(view.chips.is_empty());
        assert_eq!(
            view.note,
            "Базы списков в этой сборке нет, их можно вписать вручную."
        );
    }

    #[test]
    fn log_toggle_requires_readable_bypass_file() {
        assert_eq!(log_state(Ok(true), true), (Some(true), true));
        assert_eq!(log_state(Ok(false), true), (Some(false), false));
        // Файл исключений не прочитан: журнал не должен запускать запись в bypass.json.
        assert_eq!(log_state(Ok(true), false), (None, false));
        assert_eq!(
            log_state(Err("помощник недоступен".into()), true),
            (None, false)
        );
    }

    #[test]
    fn dirty_only_when_form_or_log_differs_from_file() {
        let saved = Bypass {
            bittorrent: true,
            entries: names(&["example.com"]),
        };
        assert!(!is_dirty(Some(&saved), &saved.clone(), Some(false), false));
        let edited = Bypass {
            bittorrent: true,
            entries: names(&["example.com", "*.ru"]),
        };
        assert!(is_dirty(Some(&saved), &edited, Some(false), false));
        assert!(is_dirty(Some(&saved), &saved, Some(false), true));
        // Журнал не прочитан: флажок недоступен и не считается изменением.
        assert!(!is_dirty(Some(&saved), &saved, None, true));
        // Файл не прочитан: изменений нет, пока пользователь ничего не правил.
        assert!(!is_dirty(None, &edited, None, false));
    }
}
