import { Scroll, Text, View } from "nsh";
import { Input, Select } from "nsh/base";
import { Admin } from "vpnadmin/native";
import type { AppState } from "./state";
import { button, card } from "./styles";
import { PanelSection } from "./PanelSection";
import { AwgSection } from "./AwgSection";

export function ServerView(props: { state: AppState }) {
  const state = props.state;
  const { installPanelKey, panelTab, entries, keys, panelUrl, panelToken, showPanelForm, editHost, editName, armed, hosts, selected, name, target, password, busy, ready, run, log, panelProgress, panelHost, field } = state;
  return <View style={{ gap: 12 }}><Text style={{ color: "#fff", fontSize: 28, fontWeight: "700" }}>{selected() ? hosts().find(h => h.id === selected())?.name : "Новый сервер"}</Text>
      {selected() ? <View style={{ flexDirection: "row", gap: 8 }}>
        {([ ["server", "Сервер"], ["clients", "Клиенты"], ["inbounds", "Подключения"], ["settings", "Настройки"] ] as const).map(([id, label]) => <View role="button" onPress={() => panelTab.set(id)} style={{ ...button, backgroundColor: panelTab() === id ? "#4a6684" : "#263b53" }}><Text style={{ color: "#fff" }}>{label}</Text></View>)}
      </View> : null}
      {(!selected() || panelTab() === "server") ? <View style={{ gap: 12 }}>
      {selected() ? <View style={card}><Text style={{ color: "#b5c6d9" }}>{hosts().find(h => h.id === selected())?.ssh_target}</Text><View role="button" style={button} onPress={() => { const host = hosts().find(h => h.id === selected()); if (!host) return; const key = `host:${host.id}`; if (armed() !== key) { armed.set(key); return; } armed.set(""); if (!busy()) void run(async () => { const result = await Admin.deleteHost(host.id); if (!JSON.parse(result).error) { selected.set(""); ready.set(""); } return result; }); }}><Text style={{ color: "#fff" }}>{armed() === `host:${selected()}` ? "Подтвердить удаление сервера из приложения" : "Удалить сервер из приложения"}</Text></View><View role="button" style={button} onPress={() => { const host = hosts().find(h => h.id === selected()); if (host) { editName.set(host.name); editHost.set(!editHost()); } }}><Text style={{ color: "#fff" }}>Переименовать сервер</Text></View>{editHost() ? <View style={{ gap: 8 }}><Input value={editName()} onChange={e => editName.set(e.value)} placeholder="Название" style={field} /><View role="button" style={button} onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && !busy()) void run(async () => { const result = await Admin.updateHost(host.id, editName()); if (!JSON.parse(result).error) { editHost.set(false); ready.set(""); } return result; }); }}><Text style={{ color: "#fff" }}>Сохранить сервер</Text></View></View> : null}<Text style={{ color: "#b5c6d9" }}>SSH-ключ</Text><Select
        accessibilityLabel="SSH-ключ"
        value={hosts().find(h => h.id === selected())?.ssh_key || ""}
        disabled={busy()}
        items={[
          { value: "", title: "Автоматически" },
          { value: "@system", title: "Системный SSH" },
          ...(hosts().find(h => h.id === selected())?.ssh_key && hosts().find(h => h.id === selected())?.ssh_key !== "@system" && !keys().some(key => key.name === hosts().find(h => h.id === selected())?.ssh_key)
            ? [{ value: hosts().find(h => h.id === selected())!.ssh_key!, title: hosts().find(h => h.id === selected())!.ssh_key! }]
            : []),
          ...keys().map(key => ({ value: key.name, title: key.name })),
        ]}
        trigger={<View style={button}><Text style={{ color: "#fff" }}>{hosts().find(h => h.id === selected())?.ssh_key === "@system" ? "Системный SSH" : hosts().find(h => h.id === selected())?.ssh_key || "Автоматически"} ▾</Text></View>}
        popupStyle={{ backgroundColor: "#17283d", borderRadius: 8 }}
        itemStyle={{ color: "#fff", padding: 10 }}
        onChange={({ value }) => {
          const host = hosts().find(h => h.id === selected());
          if (host && value !== null && !busy()) {
            ready.set("");
            void run(() => Admin.setHostKey(host.id, value));
          }
        }}
      /><Input masked value={password()} onChange={e => password.set(e.value)} placeholder="SSH-пароль" style={field} /><View role="button" onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && !busy()) { const secret = password(); password.set(""); void run(async () => { const result = await Admin.addKey(host.ssh_target, secret, host.ssh_key || ""); if (!JSON.parse(result).error) ready.set(host.id); return result; }); } }} style={button}><Text style={{ color: "#fff" }}>Установить SSH-ключ</Text></View><View role="button" onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && !busy()) void run(async () => { const result = await Admin.checkSsh(host.ssh_target, host.ssh_key || ""); if (!JSON.parse(result).error) ready.set(host.id); return result; }); }} style={button}><Text style={{ color: "#fff" }}>Проверить SSH</Text></View><View role="button" style={button} onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && password() && !busy()) { const secret = password(); password.set(""); void run(() => Admin.checkSshPassword(host.ssh_target, secret, host.ssh_key || "")); } }}><Text style={{ color: "#fff" }}>Проверить SSH по паролю</Text></View></View> : <View style={card}><Text style={{ color: "#a9bad0", fontSize: 13 }}>Данные сервера</Text><Input value={name()} onChange={e => name.set(e.value)} placeholder="Название" style={field} /><Input value={target()} onChange={e => target.set(e.value)} placeholder="root@адрес" style={field} /><View role="button" onPress={() => { if (!busy()) void run(() => Admin.saveHost(name(), target())); }} style={button}><Text style={{ color: "#fff" }}>Добавить</Text></View></View>}
      {selected() && ready() === selected() && !entries().find(e => e.id === selected())?.awg_id ? <View role="button" onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && !busy()) { log.set("Запуск установки…"); void run(() => Admin.installAwg(host.name, host.ssh_target, host.ssh_key || "")); } }} style={button}><Text style={{ color: "#fff" }}>Установить AmneziaWG</Text></View> : null}
      {selected() && ready() === selected() && !entries().find(e => e.id === selected())?.panel_id ? <View style={card}><View role="button" onPress={() => installPanelKey.set(!installPanelKey())} style={button}><Text style={{ color: "#fff" }}>{installPanelKey() ? "✓ Установить SSH-ключ на сервер" : "Установить SSH-ключ на сервер"}</Text></View><View role="button" style={button} onPress={() => {
        const host = hosts().find(h => h.id === selected());
        if (host && !busy() && !panelProgress().running) {
          panelHost.set(host.id);
          const secret = password();
          password.set("");
          void run(() => Admin.installPanel(host.ssh_target, host.ssh_key || "", secret, installPanelKey()));
        }
      }}><Text style={{ color: "#fff" }}>Установить 3x-ui</Text></View></View> : null}
      {selected() && !entries().find(e => e.id === selected())?.panel_id ? <View style={{ gap: 8 }}><View role="button" style={button} onPress={() => showPanelForm.set(!showPanelForm())}><Text style={{ color: "#fff" }}>Добавить существующую панель</Text></View>{showPanelForm() ? <View style={{ gap: 8 }}><Input value={panelUrl()} onChange={e => panelUrl.set(e.value)} placeholder="Адрес панели" style={field} /><Input masked value={panelToken()} onChange={e => panelToken.set(e.value)} placeholder="API-токен" style={field} /><View role="button" style={button} onPress={() => { const host = hosts().find(h => h.id === selected()); if (host && !busy()) { const token = panelToken(); panelToken.set(""); void run(async () => { const result = await Admin.addExistingPanel(host.id, panelUrl(), token); if (!JSON.parse(result).error) showPanelForm.set(false); return result; }); } }}><Text style={{ color: "#fff" }}>Сохранить панель</Text></View></View> : null}</View> : null}
      {selected() === panelHost() && panelProgress().log?.length ? <Scroll style={{ maxHeight: 180 }}><Text style={{ color: "#b5c6d9" }}>{panelProgress().log?.join("\n")}</Text></Scroll> : null}
      {selected() === panelHost() && panelProgress().success ? <View role="button" style={button} onPress={() => {
        const host = hosts().find(h => h.id === selected());
        if (host && !busy()) void run(async () => { const result = await Admin.saveInstalledPanel(host.name, host.ssh_target); if (!JSON.parse(result).error) panelHost.set(""); return result; });
      }}><Text style={{ color: "#fff" }}>Сохранить панель</Text></View> : null}
      </View> : null}
      {selected() && panelTab() !== "server" ? <PanelSection state={state} /> : null}
      {selected() && (panelTab() === "clients" || panelTab() === "settings") ? <AwgSection state={state} /> : null}
      {selected() && panelTab() === "clients" && !entries().find(entry => entry.id === selected())?.panel_id && !entries().find(entry => entry.id === selected())?.awg_id ? <View style={card}><Text style={{ color: "#a9bad0" }}>Установите 3x-ui или AmneziaWG во вкладке «Сервер», чтобы добавить клиентов.</Text></View> : null}
      </View>;
}
