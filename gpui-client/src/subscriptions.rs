//! Окно «Подписки»: сохранённые подписки и их конфигурации. Конфигурация попадает в основной список
//! только по кнопке «Добавить». Все обращения к vpn_core идут в фоне, а не в UI-потоке.

use super::{ghost, ACCENT, BG, ERR, LINE, MUTED, OK, SURFACE, SURFACE_HOVER, TEXT};
use gpui::{div, hsla, prelude::*, px, rgb, Context, EventEmitter, Window};
use serde_json::Value;

/// Фон карточек и полей (тот же, что у плашек в routing.rs).
const FIELD: u32 = 0x0a1930;

/// Конфигурация подписки, готовая к показу. Ссылка (секрет) сюда не попадает.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemView {
    pub id: String,
    pub name: String,
    /// Транспорт и защита через «·», например «xhttp · tls».
    pub label: String,
    /// Уже есть в основном списке.
    pub added: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubView {
    pub id: String,
    pub title: String,
    pub items: Vec<ItemView>,
}

/// Разбирает ответ vpn_core в показываемый вид. Записи без id пропускаются: на них нельзя сослаться.
pub fn parse(values: &[Value]) -> Vec<SubView> {
    values
        .iter()
        .filter_map(|sub| {
            let id = text(sub, "id");
            if id.is_empty() {
                return None;
            }
            let items = sub["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let id = text(item, "id");
                    (!id.is_empty()).then(|| ItemView {
                        id,
                        name: or_default(text(item, "name"), "Конфигурация"),
                        label: transport_label(&text(item, "transport"), &text(item, "security")),
                        added: item["added"].as_bool().unwrap_or(false),
                    })
                })
                .collect();
            Some(SubView {
                id,
                title: or_default(text(sub, "title"), "Подписка"),
                items,
            })
        })
        .collect()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().trim().to_owned()
}

fn or_default(value: String, fallback: &str) -> String {
    if value.is_empty() {
        fallback.to_owned()
    } else {
        value
    }
}

/// «транспорт · защита», пустые части опускаются, без данных — «—».
pub fn transport_label(transport: &str, security: &str) -> String {
    let parts: Vec<&str> = [transport, security]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        "—".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// Двойное нажатие: первое взводит кнопку для `id`, второе на той же подписке подтверждает.
/// Возвращает true только при подтверждении; после него кнопка снова взведена не будет.
pub fn confirm_second_click(armed: &mut Option<String>, id: &str) -> bool {
    if armed.as_deref() == Some(id) {
        *armed = None;
        true
    } else {
        *armed = Some(id.to_owned());
        false
    }
}

/// Число конфигураций с правильным склонением: «1 конфигурация», «2 конфигурации», «5 конфигураций».
pub fn configs(count: usize) -> String {
    let word = if count % 10 == 1 && count % 100 != 11 {
        "конфигурация"
    } else if matches!(count % 10, 2..=4) && !matches!(count % 100, 12..=14) {
        "конфигурации"
    } else {
        "конфигураций"
    };
    format!("{count} {word}")
}

fn item_count(summary: &Value) -> usize {
    summary["items"].as_array().map_or(0, Vec::len)
}

/// Событие для главного окна: набор конфигураций в основном списке изменился.
pub struct ProfilesChanged;

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Info,
    Ok,
    Error,
}

pub struct Subscriptions {
    open: bool,
    /// Текст идущей операции. Пока он есть, новые действия не запускаются.
    busy: Option<&'static str>,
    subs: Vec<SubView>,
    status: Option<(String, Tone)>,
    /// Подписка, у которой «Удалить» уже нажата один раз.
    armed_delete: Option<String>,
}

impl EventEmitter<ProfilesChanged> for Subscriptions {}

impl Subscriptions {
    pub fn new() -> Self {
        Self {
            open: false,
            busy: None,
            subs: Vec::new(),
            status: None,
            armed_delete: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// «Подписки» в нижней панели: открывает окно и перечитывает список.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        self.run("Загружаем подписки…", || Ok((None, false)), cx);
    }

    /// «Импорт из буфера» с одной https-ссылкой: сохраняет подписку и открывает окно.
    /// В основной список ничего не добавляется. Ссылка здесь не выводится никуда.
    pub fn add_url(&mut self, url: String, cx: &mut Context<Self>) {
        self.open = true;
        if self.busy.is_some() {
            self.status = Some(("Дождитесь окончания текущей операции".into(), Tone::Info));
            cx.notify();
            return;
        }
        self.run(
            "Загружаем подписку…",
            move || {
                let summary = vpn_core::subscription::add_subscription(&url)?;
                let text = format!("Подписка сохранена: {}", configs(item_count(&summary)));
                Ok((Some(text), false))
            },
            cx,
        );
    }

    fn refresh(&mut self, id: String, cx: &mut Context<Self>) {
        self.run(
            "Обновляем подписку…",
            move || {
                let summary = vpn_core::subscription::refresh_subscription(&id)?;
                let text = format!("Подписка обновлена: {}", configs(item_count(&summary)));
                Ok((Some(text), false))
            },
            cx,
        );
    }

    /// Первое нажатие взводит «Точно?», второе удаляет. Основной список не трогается.
    fn delete_click(&mut self, id: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if confirm_second_click(&mut self.armed_delete, &id) {
            self.run(
                "Удаляем подписку…",
                move || {
                    vpn_core::subscription::delete_subscription(&id)?;
                    Ok((Some("Подписка удалена".into()), false))
                },
                cx,
            );
        } else {
            self.status = Some(("Нажмите ещё раз, чтобы удалить подписку".into(), Tone::Info));
            cx.notify();
        }
    }

    fn add_item(&mut self, sub_id: String, item_id: String, cx: &mut Context<Self>) {
        self.run(
            "Добавляем в список…",
            move || {
                vpn_core::subscription::add_subscription_item(&sub_id, &item_id)?;
                Ok((Some("Конфигурация добавлена в список".into()), true))
            },
            cx,
        );
    }

    /// Выполняет `work` в фоне, затем перечитывает список. Во время работы повторные вызовы игнорируются.
    fn run(
        &mut self,
        label: &'static str,
        work: impl FnOnce() -> Result<(Option<String>, bool), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        self.armed_delete = None;
        self.status = None;
        let task = cx.background_spawn(async move {
            let result = work();
            let list = vpn_core::subscription::list_subscriptions();
            (result, list)
        });
        cx.spawn(async move |this, cx| {
            let (result, list) = task.await;
            this.update(cx, |this, cx| this.finish(result, list, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Второй bool в результате: основной список изменился и его нужно перечитать.
    fn finish(
        &mut self,
        result: Result<(Option<String>, bool), String>,
        list: Result<Vec<Value>, String>,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        let main_changed = matches!(result, Ok((_, true)));
        if let Ok(list) = &list {
            self.subs = parse(list);
        }
        self.status = match (result, list) {
            (Err(error), _) | (Ok(_), Err(error)) => {
                Some((format!("Ошибка: {error}"), Tone::Error))
            }
            (Ok((Some(text), _)), Ok(_)) => Some((text, Tone::Ok)),
            (Ok((None, _)), Ok(_)) => None,
        };
        if main_changed {
            cx.emit(ProfilesChanged);
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.armed_delete = None;
        cx.notify();
    }
}

/// Поясняющий текст мелким приглушённым шрифтом.
fn note(text: impl IntoElement) -> gpui::Div {
    div().text_xs().text_color(rgb(MUTED)).child(text)
}

impl Render for Subscriptions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy.is_some();
        let mut body = div()
            .id("subscriptions-body")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if self.subs.is_empty() && !busy {
            body = body.child(note(
                "Подписок пока нет. Скопируйте ссылку подписки (https://…) и нажмите «Импорт из буфера» в главном окне. Конфигурации появятся здесь, а в список попадут только выбранные.",
            ));
        }

        // Счётчик даёт уникальные id кнопкам всех карточек.
        let mut seq = 0usize;
        for sub in &self.subs {
            let armed = self.armed_delete.as_deref() == Some(sub.id.as_str());
            let (refresh_id, delete_id) = (sub.id.clone(), sub.id.clone());
            let mut card = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(FIELD))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .truncate()
                                .child(sub.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .flex_shrink_0()
                                .child(
                                    ghost(("sub-refresh", seq), "Обновить")
                                        .when(busy, |el| el.opacity(0.5))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.busy.is_none() {
                                                this.refresh(refresh_id.clone(), cx);
                                            }
                                        })),
                                )
                                .child(
                                    ghost(
                                        ("sub-delete", seq),
                                        if armed {
                                            "Точно?"
                                        } else {
                                            "Удалить"
                                        },
                                    )
                                    .text_color(rgb(ERR))
                                    .when(busy, |el| el.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.delete_click(delete_id.clone(), cx);
                                        },
                                    )),
                                ),
                        ),
                );
            seq += 1;

            if sub.items.is_empty() {
                card = card.child(note("В подписке нет поддерживаемых конфигураций."));
            }
            for item in &sub.items {
                seq += 1;
                let action = if item.added {
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("✓ в списке")
                        .into_any_element()
                } else {
                    let (sub_id, item_id) = (sub.id.clone(), item.id.clone());
                    div()
                        .id(("sub-add", seq))
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .text_xs()
                        .bg(rgb(ACCENT))
                        .text_color(rgb(BG))
                        .cursor_pointer()
                        .when(busy, |el| el.opacity(0.5))
                        .child("Добавить")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.add_item(sub_id.clone(), item_id.clone(), cx);
                        }))
                        .into_any_element()
                };
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(SURFACE))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(item.name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .truncate()
                                        .child(item.label.clone()),
                                ),
                        )
                        .child(action),
                );
            }
            body = body.child(card);
        }

        let status_line = match (&self.status, self.busy) {
            (_, Some(label)) => note(label),
            (Some((text, tone)), None) => div()
                .text_xs()
                .text_color(rgb(match tone {
                    Tone::Ok => OK,
                    Tone::Error => ERR,
                    Tone::Info => MUTED,
                }))
                .child(text.clone()),
            (None, None) => div(),
        };

        div()
            .id("subscriptions-backdrop")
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
                            .child("Подписки"),
                    )
                    .child(body)
                    .child(status_line)
                    .child(
                        div().flex().justify_end().child(
                            div()
                                .id("subscriptions-close")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(SURFACE_HOVER)).text_color(rgb(TEXT)))
                                .child("Закрыть")
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_reads_items_and_marks_added_ones() {
        let subs = parse(&[json!({
            "id": "s1",
            "title": "Fake",
            "updated_at": 1,
            "items": [
                {"id": "i1", "name": "One", "host": "a.example.com", "port": 443,
                 "transport": "xhttp", "security": "tls", "added": true},
                {"id": "i2", "name": "Two", "host": "b.example.com", "port": 443,
                 "transport": "tcp", "security": "tls", "added": false}
            ]
        })]);
        assert_eq!(
            subs,
            vec![SubView {
                id: "s1".into(),
                title: "Fake".into(),
                items: vec![
                    ItemView {
                        id: "i1".into(),
                        name: "One".into(),
                        label: "xhttp · tls".into(),
                        added: true,
                    },
                    ItemView {
                        id: "i2".into(),
                        name: "Two".into(),
                        label: "tcp · tls".into(),
                        added: false,
                    },
                ],
            }]
        );
    }

    #[test]
    fn parse_uses_safe_defaults_and_skips_entries_without_id() {
        let subs = parse(&[
            json!({
                "id": "s1",
                "items": [
                    {"id": "i1", "transport": null, "security": null},
                    {"name": "no id"}
                ]
            }),
            json!({"title": "no id"}),
        ]);
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].title, "Подписка");
        assert_eq!(subs[0].items.len(), 1);
        assert_eq!(subs[0].items[0].name, "Конфигурация");
        assert_eq!(subs[0].items[0].label, "—");
        assert!(!subs[0].items[0].added);
    }

    #[test]
    fn parse_of_no_subscriptions_is_empty() {
        assert!(parse(&[]).is_empty());
    }

    #[test]
    fn transport_label_joins_known_parts() {
        assert_eq!(transport_label("xhttp", "tls"), "xhttp · tls");
        assert_eq!(transport_label("tcp", ""), "tcp");
        assert_eq!(transport_label("", "tls"), "tls");
        assert_eq!(transport_label("", ""), "—");
    }

    #[test]
    fn second_click_confirms_only_the_armed_subscription() {
        let mut armed = None;
        assert!(!confirm_second_click(&mut armed, "a"));
        assert_eq!(armed.as_deref(), Some("a"));
        assert!(!confirm_second_click(&mut armed, "b"));
        assert_eq!(armed.as_deref(), Some("b"));
        assert!(confirm_second_click(&mut armed, "b"));
        assert_eq!(armed, None);
        assert!(!confirm_second_click(&mut armed, "b"));
    }

    #[test]
    fn configs_word_follows_russian_plural() {
        assert_eq!(configs(0), "0 конфигураций");
        assert_eq!(configs(1), "1 конфигурация");
        assert_eq!(configs(2), "2 конфигурации");
        assert_eq!(configs(4), "4 конфигурации");
        assert_eq!(configs(5), "5 конфигураций");
        assert_eq!(configs(11), "11 конфигураций");
        assert_eq!(configs(12), "12 конфигураций");
        assert_eq!(configs(21), "21 конфигурация");
        assert_eq!(configs(22), "22 конфигурации");
        assert_eq!(configs(111), "111 конфигураций");
    }

    #[test]
    fn clipboard_routing_uses_subscription_only_for_one_https_token() {
        use vpn_core::subscription::subscription_url;
        assert_eq!(
            subscription_url("https://sub.example.com/x\n"),
            Some("https://sub.example.com/x")
        );
        assert_eq!(subscription_url("http://sub.example.com/x"), None);
        assert_eq!(
            subscription_url(
                "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?type=tcp#One"
            ),
            None
        );
        assert_eq!(
            subscription_url("https://a.example.com/x https://b.example.com/y"),
            None
        );
    }
}
