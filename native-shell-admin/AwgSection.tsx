import { Clipboard, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { Admin } from "vpnadmin/native";
import type { AppState } from "./state";
import { button, card } from "./styles";

export function AwgSection(props: { state: AppState }) {
  const { panelTab, configOwner, entries, awg, clients, clientName, config, armed, selected, message, busy, run, loadClients, field } = props.state;
  const shareLink = signal("");
  const qr = signal<{ size: number; dark: boolean[] } | null>(null);
  async function showShare(client: string, result: string) {
    const data = JSON.parse(result);
    if (data.error) { message.set(data.error); return; }
    configOwner.set(client); config.set(data.config); shareLink.set(data.link || "");
    const matrix = JSON.parse(await Admin.qrMatrix(data.config));
    qr.set(matrix.error ? null : matrix);
  }
  const node = () => awg().find(a => a.id === entries().find(e => e.id === selected())?.awg_id);
  return selected() && node() ? <View style={card}>
    <Text style={{ color: "#fff", fontSize: 20, fontWeight: "700" }}>AmneziaWG</Text>
    {panelTab() === "settings" ? <View style={{ gap: 8 }}>
      <View role="button" style={button} onPress={() => { const n = node(); if (!n) return; const key = `uninstall:${n.id}`; if (armed() !== key) { armed.set(key); return; } armed.set(""); if (!busy()) void run(() => Admin.uninstallAwg(n.id)); }}><Text style={{ color: "#fff" }}>{armed() === `uninstall:${node()?.id}` ? "Подтвердить удаление AmneziaWG с сервера" : "Удалить AmneziaWG с сервера"}</Text></View>
      <View role="button" style={button} onPress={() => { const n = node(); if (n && !busy()) void run(() => Admin.awgStatus(n.id)); }}><Text style={{ color: "#fff" }}>Проверить состояние</Text></View>
    </View> : null}
    {panelTab() === "clients" ? <View style={{ gap: 12 }}>
      <View role="button" style={button} onPress={() => { const n = node(); if (n) void loadClients(n.id); }}><Text style={{ color: "#fff" }}>Обновить список</Text></View>
      <View style={{ backgroundColor: "#203248", borderRadius: 10, padding: 14, gap: 10 }}>
        <Text style={{ color: "#f4f7fb", fontSize: 16, fontWeight: "600" }}>Добавить клиента</Text>
        <Input value={clientName()} onChange={e => clientName.set(e.value)} placeholder="Имя клиента" style={field} />
        <View role="button" style={button} onPress={() => { const n = node(); if (n && !busy()) void run(async () => { const result = await Admin.awgAddClient(n.id, clientName()); await showShare(clientName(), result); await loadClients(n.id); return result; }); }}><Text style={{ color: "#fff" }}>Добавить клиента</Text></View>
      </View>
      <Text style={{ color: "#a9bad0", fontSize: 13 }}>Клиенты AmneziaWG</Text>
      {clients().map(c => <View style={{ backgroundColor: "#203248", borderRadius: 10, padding: 14, gap: 8 }}>
        <View role="button" onPress={() => { const n = node(); if (n) void Admin.awgClientConfig(n.id, c.name).then(result => showShare(c.name, result)); }}><Text style={{ color: "#fff" }}>{c.name} · {c.address}</Text></View>
        {configOwner() === c.name && config() ? <View style={{ gap: 8 }}>
          <Text style={{ color: "#b8cbe1" }}>{config()}</Text>
          <View role="button" style={button} onPress={() => void Clipboard.writeText(shareLink())}><Text style={{ color: "#fff" }}>Скопировать ссылку Amnezia</Text></View>
          <View role="button" style={button} onPress={() => void Clipboard.writeText(config())}><Text style={{ color: "#fff" }}>Скопировать конфигурацию</Text></View>
          {qr() ? <View style={{ alignSelf: "center", backgroundColor: "#fff", padding: 8, gap: 0 }}>{Array.from({ length: qr()!.size }, (_, y) => <View style={{ flexDirection: "row", gap: 0 }}>{Array.from({ length: qr()!.size }, (_, x) => <View style={{ width: 5, height: 5, backgroundColor: qr()!.dark[y * qr()!.size + x] ? "#000" : "#fff" }} />)}</View>)}</View> : null}
          <Text style={{ color: "#a9bad0", fontSize: 12 }}>QR содержит конфигурацию для сканирования в AmneziaWG.</Text>
        </View> : null}
        <View role="button" style={button} onPress={() => { const n = node(); if (n && !busy()) void run(() => Admin.awgPin(n.id, c.name)); }}><Text style={{ color: "#fff" }}>Добавить профиль в VPN-клиент</Text></View>
        <View role="button" style={button} onPress={() => { const key = `awg:${c.name}`; const n = node(); if (armed() !== key) { armed.set(key); return; } armed.set(""); if (n && !busy()) void run(async () => { const result = await Admin.deleteAwgClient(n.id, c.name); if (!JSON.parse(result).error) { config.set(""); shareLink.set(""); qr.set(null); await loadClients(n.id); } return result; }); }}><Text style={{ color: "#fff" }}>{armed() === `awg:${c.name}` ? "Подтвердить удаление клиента" : "Удалить клиента"}</Text></View>
      </View>)}
      {clients().length === 0 ? <Text style={{ color: "#91a4ba" }}>Список клиентов пуст. Обновите список.</Text> : null}
    </View> : null}
  </View> : null;
}
