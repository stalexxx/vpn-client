import { Clipboard, mount, Scroll, signal, Text, View } from "nsh";
import { Input } from "nsh/base";
import { currentWindow, isAvailable as desktopAvailable, Tray } from "nsh/desktop";
import { Vpn } from "vpnclient/native";
import trayConnected from "./tray-connected.svg";
import trayDisconnected from "./tray-disconnected.svg";

type Profile = { kind: string; label: string; id?: string; server_id?: string; inbound_id?: number; email?: string; country?: string };
type Item = { id: string; name: string; transport?: string; security?: string; added: boolean };
type Subscription = { id: string; title: string; items: Item[] };
type Counters = { ts_ms: number; vpn: { up: number; down: number }; direct: { up: number; down: number } };
type Traffic = { down: number; up: number; downRate: number | null; upRate: number | null };
type Probe = { ms: number | null; udp: boolean; error: string | null };
type Page = "profiles" | "subscriptions" | "settings";

const buttonStyle = { backgroundColor: "#2c3947", padding: 10, borderRadius: 8 };
const labelStyle = { color: "#ffffff" };
function Button(props: { label: string; press: () => void }) {
  return <View role="button" onPress={props.press} style={buttonStyle}><Text style={labelStyle}>{props.label}</Text></View>;
}
function bytes(n: number) { return n >= 1073741824 ? `${(n / 1073741824).toFixed(2)} ГБ` : n >= 1048576 ? `${(n / 1048576).toFixed(1)} МБ` : n >= 1024 ? `${(n / 1024).toFixed(1)} КБ` : `${Math.round(n)} Б`; }
function App() {
  if (desktopAvailable) {
    const window = currentWindow();
    window.set({ titleBar: { style: "hidden", height: 48 }, minSize: { width: 720, height: 600 } });
    window.setBounds({ size: { width: 840, height: 780 } });
  }
  const profiles = signal<Profile[]>([]);
  const selected = signal("");
  const page = signal<Page>("profiles");
  const status = signal("Загрузка…");
  const message = signal("");
  const subscriptions = signal<Subscription[]>([]);
  const entries = signal("");
  const bittorrent = signal(false);
  const log = signal<string | null>(null);
  const logSaved = signal<string | null>(null);
  const settingsLoaded = signal(false);
  const mcpEnabled = signal(false);
  const mcpAvailable = signal(false);
  const mcpActive = signal(false);
  const armed = signal("");
  const traffic = signal<Record<"vpn" | "direct", Traffic> | null>(null);
  const history = signal<Record<"vpn" | "direct", [number, number][]>>({ vpn: [], direct: [] });
  const busy = signal(false);
  const probeResults = signal<Record<string, Probe>>({});
  const exitIp = signal("");
  let ipGeneration = 0;
  let lastConnected = false;
  let polling = false;
  let previous: Counters | null = null;
  function key(p: Profile) { return p.kind === "imported" ? `imported:${p.id}` : `${p.server_id}:${p.inbound_id}:${p.email}`; }
  async function refreshProfiles() {
    const data = JSON.parse(await Vpn.profiles());
    if (data.error) { message.set(`Ошибка: ${data.error}`); return; }
    profiles.set(data.profiles);
    if (!data.profiles.some((p: Profile) => key(p) === selected())) {
      // A running helper does not expose the active profile; do not claim the first is active.
      const first = status() === "Отключено" ? data.profiles[0] : undefined;
      selected.set(first ? key(first) : ""); Vpn.selectProfile(JSON.stringify(first || {}));
    }
  }
  function flag(country?: string) {
    if (!country || !/^[a-z]{2}$/i.test(country)) return "";
    return [...country.toUpperCase()].map(c => String.fromCodePoint(127397 + c.charCodeAt(0))).join("");
  }
  function refreshProbes() { probeResults.set(JSON.parse(Vpn.probeResults())); }
  async function refreshIp() {
    const current = ++ipGeneration;
    exitIp.set("Проверяем…");
    const ip = await Vpn.exitIp();
    if (current === ipGeneration && lastConnected) exitIp.set(ip);
  }
  async function refreshStatus() {
    if (polling) return;
    polling = true;
    try {
    const value = await Vpn.status(); status.set(value);
    const connected = value === "Подключено";
    if (connected !== lastConnected) {
      lastConnected = connected;
      if (connected) void refreshIp();
      else { ipGeneration++; exitIp.set(""); }
    }
    if (desktopAvailable) Tray.set({ icon: value === "Подключено" ? trayConnected : trayDisconnected, tooltip: `VPN: ${value}` });
    if (value !== "Подключено") { previous = null; traffic.set(null); history.set({ vpn: [], direct: [] }); return; }
    const now: Counters | null = JSON.parse(await Vpn.stats());
    if (!now || !now.vpn || !now.direct) { previous = null; traffic.set(null); history.set({ vpn: [], direct: [] }); return; }
    const dt = previous ? (now.ts_ms - previous.ts_ms) / 1000 : 0;
    function row(route: "vpn" | "direct"): Traffic {
      const cur = now![route], old = previous?.[route];
      return { down: cur.down, up: cur.up,
        downRate: old && dt > 0 && cur.down >= old.down ? (cur.down - old.down) / dt : null,
        upRate: old && dt > 0 && cur.up >= old.up ? (cur.up - old.up) / dt : null };
    }
    traffic.set({ vpn: row("vpn"), direct: row("direct") });
    if (previous && dt > 0) {
      const next = { ...history() };
      for (const route of ["vpn", "direct"] as const) {
        const down = now[route].down - previous[route].down, up = now[route].up - previous[route].up;
        next[route] = down < 0 || up < 0 ? [] : [...next[route], [down / dt, up / dt] as [number, number]].slice(-36);
      }
      history.set(next);
    }
    previous = now;
    } finally { polling = false; }
  }
  async function refreshSubscriptions() {
    const data = JSON.parse(await Vpn.subscriptions());
    if (data.error) message.set(`Ошибка: ${data.error}`); else subscriptions.set(data.subscriptions);
  }
  async function openSettings() {
    settingsLoaded.set(false);
    const [data, mcp] = await Promise.all([Vpn.settings(), Vpn.mcpSettings()]).then(values => values.map(value => JSON.parse(value)));
    if (data.error) { message.set(`Ошибка: ${data.error}`); return; }
    if (mcp.error) { message.set(`Ошибка MCP: ${mcp.error}`); return; }
    mcpAvailable.set(mcp.available); mcpEnabled.set(mcp.enabled); mcpActive.set(mcp.active);
    entries.set(data.bypass.entries.join("\n")); bittorrent.set(data.bypass.bittorrent);
    log.set(data.log); logSaved.set(data.log); settingsLoaded.set(true); page.set("settings");
  }
  async function run(work: () => Promise<void>) {
    if (busy()) return;
    busy.set(true);
    try { await work(); } catch (error) { message.set(`Ошибка: ${error}`); }
    finally { busy.set(false); }
  }
  async function selectProfile(p: Profile) {
    if (busy() || key(p) === selected()) return;
    if (status() === "Подключено") {
      await run(async () => {
        const result = await Vpn.connect(JSON.stringify(p));
        message.set(result);
        if (!result.startsWith("Ошибка:")) { selected.set(key(p)); Vpn.selectProfile(JSON.stringify(p)); }
        await refreshStatus();
        if (!result.startsWith("Ошибка:") && lastConnected) void refreshIp();
      });
    } else { selected.set(key(p)); Vpn.selectProfile(JSON.stringify(p)); }
    armed.set("");
  }
  async function importClipboard() {
    await run(async () => { message.set(await Vpn.import(await Clipboard.readText())); await refreshProfiles(); await refreshSubscriptions(); });
  }
  async function action(action: string, id: string, item = "") {
    await run(async () => { message.set(await Vpn.subscriptionAction(action, id, item)); armed.set(""); await refreshSubscriptions(); await refreshProfiles(); });
  }
  void Vpn.startControl().then(error => { if (error) message.set(error); });
  void refreshStatus().then(() => { void refreshProfiles(); Vpn.startProbes(); refreshProbes(); });
  setInterval(() => { void refreshStatus(); }, 1000);
  setInterval(refreshProbes, 5000);
  function Header() {
    return <View desktop={{ windowDrag: true }} style={{ height: 32, flexDirection: "row", justifyContent: "flex-end", alignItems: "center" }}>
      <Text style={{ color: "#92a6c0", fontSize: 11, marginRight: 12 }}>{Vpn.buildVersion()}</Text>
      <Text style={{ color: "#48d9ff", fontSize: 18 }}>◉  </Text><Text style={{ color: "#eef6ff", fontSize: 15, fontWeight: "bold" }}>VPN</Text><Text style={{ color: "#8aa3c1", fontSize: 15 }}> CLIENT</Text>
    </View>;
  }

  function ConnectionPanel() {
    return <View style={{ flex: 1, backgroundColor: "#101a30", backgroundImage: "linear-gradient(145deg, #242039 0%, #131c31 50%, #0c2531 100%)", borderColor: "#39435d", borderWidth: 1, borderRadius: 14, overflow: "hidden", justifyContent: "center", alignItems: "center", minHeight: 0 }}>
          <View role="button" onPress={() => { const p = profiles().find(p => key(p) === selected()); if (status() === "Подключено") { void run(async () => { message.set(await Vpn.disconnect()); await refreshStatus(); }); } else if (p) { void run(async () => { message.set(await Vpn.connect(JSON.stringify(p))); await refreshStatus(); if (lastConnected) void refreshIp(); }); } }} style={{ width: 150, height: 150, borderRadius: 75, borderWidth: 2, borderColor: status() === "Подключено" ? "#d2adff" : "#84daef", backgroundColor: "#171a30", backgroundImage: "linear-gradient(145deg, #2d2948 0%, #14192c 85%)", boxShadow: status() === "Подключено" ? "0px 0px 30px #b084ff66" : "0px 0px 26px #54c8eb55", alignItems: "center", justifyContent: "center", gap: 6 }}>
            <Text style={{ color: status() === "Подключено" ? "#dfc5ff" : "#75d9ff", fontSize: 43 }}>⏻</Text>
            <Text style={{ color: "#ffffff", fontSize: 15 }}>{status() === "Подключено" ? "Отключить" : "Подключить"}</Text>
          </View>
          <View style={{ marginTop: 12 }}><Text style={{ color: status() === "Подключено" ? "#dfc5ff" : "#83b7d8", fontSize: 19, fontWeight: "bold" }}>{status()}</Text></View>
          <View style={{ marginTop: 4 }}><Text style={{ color: "#e9f3ff" }}>{profiles().find(p => key(p) === selected()) ? `Выбрано: ${profiles().find(p => key(p) === selected())!.label}` : status() === "Подключено" ? "Активный сервер неизвестен" : "Выберите сервер"}</Text></View>
          {Boolean(exitIp()) && <View style={{ marginTop: 4 }}><Text style={{ color: "#e9f3ff" }}>IP {exitIp()}</Text></View>}
        </View>;
  }

  function TrafficPanels() {
    return <View style={{ flexDirection: "column", gap: 8 }}>
          {["VPN", "Напрямую"].map((name, index) => <View style={{ minHeight: 68, backgroundColor: "#19232d", borderWidth: 1, borderColor: "#303d49", borderRadius: 9, padding: 12, gap: 7 }}>
            <Text style={{ color: "#91a3bc", fontSize: 14 }}>{index === 0 ? "Через VPN" : name}</Text>
            <View style={{ flexDirection: "row", gap: 12 }}>
              {(["Скорость", "Объём"] as const).map((column, col) => <View style={{ flex: 1, gap: 3 }}>
                <Text style={{ color: "#91a3bc", fontSize: 12 }}>{column}</Text>
                {(["down", "up"] as const).map(direction => {
                  const data = traffic()?.[index === 0 ? "vpn" : "direct"];
                  const value = data ? (col === 0 ? (direction === "down" ? data.downRate : data.upRate) : data[direction]) : null;
                  return <Text style={{ color: direction === "down" ? "#60dfd0" : "#d2a3ff", fontSize: 14 }}>{direction === "down" ? "↓ In   " : "↑ Out "}{value === null ? "—" : `${bytes(value)}${col === 0 ? "/с" : ""}`}</Text>;
                })}
              </View>)}
            </View>
            <View style={{ width: "100%", height: 24, flexDirection: "row", alignItems: "flex-end", gap: 1 }}>
              {(() => {
                const samples = history()[index === 0 ? "vpn" : "direct"];
                const peak = Math.max(1, ...samples.flat());
                return Array.from({ length: 36 }, (_, slot) => {
                  const sample = samples[slot - (36 - samples.length)];
                  return <View style={{ flex: 1, height: 24, flexDirection: "row", alignItems: "flex-end", gap: 1 }}>
                    {sample && <View style={{ flex: 1, height: Math.max(1, sample[0] / peak * 23), backgroundColor: "#60dfd0" }} />}
                    {sample && <View style={{ flex: 1, height: Math.max(1, sample[1] / peak * 23), backgroundColor: "#d2a3ff" }} />}
                  </View>;
                });
              })()}
            </View>
          </View>)}
        </View>;
  }

  function ServersPanel() {
    return <View style={{ flex: 4, minWidth: 270, backgroundColor: "#19232d", borderWidth: 1, borderColor: "#303d49", borderRadius: 14, padding: 14, gap: 12 }}>
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <Text style={{ color: "#f2f5ff", fontSize: 19, fontWeight: "bold" }}>Серверы · {profiles().length}</Text>
          <View role="button" onPress={() => { Vpn.probeNow(); refreshProbes(); void refreshProfiles(); }}><Text style={{ color: "#99aac3", fontSize: 13 }}>Обновить пинги</Text></View>
        </View>
        <Scroll style={{ flex: 1 }}><View style={{ gap: 8 }}>
          {profiles().map(p => <View style={{ flexDirection: "row", alignItems: "center", borderRadius: 9, borderWidth: 1, borderColor: selected() === key(p) ? "#579e94" : "#263541", backgroundColor: selected() === key(p) ? "#203e40" : "#202d38", padding: 10, gap: 8 }}>
            <View role="button" onPress={() => { void selectProfile(p); }} style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 10 }}>
              <Text style={{ color: selected() === key(p) ? "#83d3c2" : "#566984", fontSize: 20 }}>{selected() === key(p) ? "◉" : "○"}</Text>
              <View style={{ flex: 1, gap: 3 }}><Text style={{ color: "#f1f5ff", fontSize: 15 }}>{flag(p.country)} {p.label.split(" · ")[0]}</Text><Text style={{ color: "#9baec8", fontSize: 12 }}>{p.label.split(" · ").slice(1).join(" · ")}</Text></View>
            </View>
            <Text style={{ color: probeResults()[key(p)]?.ms == null ? "#ff858e" : probeResults()[key(p)].ms! < 150 ? "#62d6a0" : probeResults()[key(p)].ms! < 400 ? "#f4b860" : "#ff858e", fontSize: 12 }}>{!probeResults()[key(p)] ? "Проверка…" : probeResults()[key(p)].ms == null ? (probeResults()[key(p)].udp ? "● Нет ответа ICMP" : "● Недоступен") : `● ${probeResults()[key(p)].ms} мс${probeResults()[key(p)].udp ? " · ICMP" : ""}`}</Text>
            <View role="button" onPress={() => { if (armed() === key(p)) { void run(async () => { message.set(await Vpn.deleteProfile(JSON.stringify(p))); armed.set(""); await refreshProfiles(); }); } else armed.set(key(p)); }}><Text style={{ color: armed() === key(p) ? "#ff858e" : "#96a5b4" }}>{armed() === key(p) ? (p.kind === "server" ? "Убрать?" : "Точно?") : "×"}</Text></View>
          </View>)}
          {profiles().length === 0 && <Text style={{ color: "#a8c6e8" }}>Нет доступных профилей</Text>}
        </View></Scroll>
      </View>;
  }

  function SettingsPanel() {
    return <Scroll style={{ flex: 1 }}><View style={{ gap: 12 }}>
      <Text style={{ color: "#a8c6e8" }}>Исключения направляются мимо VPN. Изменения применяются при следующем подключении.</Text>
      <Button label={`${bittorrent() ? "☑" : "☐"} BitTorrent (шифрованные соединения могут не распознаться)`} press={() => bittorrent.set(!bittorrent())} />
      <Text style={labelStyle}>Домены, IP, подсети и списки geosite/geoip — по одному в строке</Text>
      <Input multiline value={entries()} onChange={e => entries.set(e.value)} placeholder="example.com" style={{ color: "#ffffff", backgroundColor: "#14243c", padding: 10, minHeight: 140 }} />
      {log() !== null && <Button label={`${log() === "info" ? "☑" : "☐"} Подробный журнал Xray (содержит адреса сайтов)`} press={() => log.set(log() === "info" ? "warning" : "info")} />}
      {mcpAvailable() ? <Button label={`${mcpEnabled() ? "☑" : "☐"} Локальное управление MCP`} press={() => { void run(async () => { const enabled = !mcpEnabled(); const error = await Vpn.setMcpEnabled(enabled); if (error) message.set(error); else { mcpEnabled.set(enabled); mcpActive.set(enabled); message.set(enabled ? "MCP включён" : "MCP выключен"); } }); }} /> : <Text style={{ color: "#92a6c0" }}>MCP недоступен на этой платформе</Text>}
      {mcpAvailable() && mcpEnabled() && !mcpActive() && <Text style={{ color: "#ffb77a" }}>MCP не запущен. Проверьте, не открыт ли другой клиент VPN, затем выключите и включите MCP.</Text>}
      <Button label="Сохранить" press={() => { if (!settingsLoaded()) return; const lines = entries().split(/\r?\n/).map(x => x.trim()).filter(Boolean); void run(async () => { const result = await Vpn.saveSettings(JSON.stringify({ bittorrent: bittorrent(), entries: lines }), log() !== logSaved() ? (log() || "") : ""); message.set(result); if (!result.startsWith("Ошибка")) logSaved.set(log()); }); }} />
    </View></Scroll>;
  }

  function Footer() {
    return <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 10 }}>
      <Text style={{ color: "#92a6c0", flex: 1 }}>{busy() ? "Выполняется операция…" : message()}</Text>
      <Button label="Импорт из буфера" press={() => { void importClipboard(); }} />
      <Button label="Подписки" press={() => { page.set("subscriptions"); void refreshSubscriptions(); }} />
      <Button label="Настройки" press={() => { void openSettings(); }} />
    </View>;
  }

  function SubscriptionsDialog() {
    return <View style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0, backgroundColor: "#000000aa", justifyContent: "center", alignItems: "center", padding: 16 }}>
      <View style={{ width: "100%", maxWidth: 560, height: "100%", maxHeight: 640, backgroundColor: "#192133", borderColor: "#485b77", borderWidth: 1, borderRadius: 12, padding: 20, gap: 16 }}>
        <Text style={{ color: "#f0f2fa", fontSize: 20, fontWeight: "bold" }}>Подписки</Text>
        <Scroll style={{ flex: 1, minHeight: 0 }}><View style={{ gap: 12 }}>
          {subscriptions().length === 0 && <Text style={{ color: "#99a8bf", fontSize: 13 }}>Подписок пока нет. Скопируйте HTTPS-ссылку и нажмите «Импорт из буфера» в главном окне.</Text>}
          {subscriptions().map(sub => <View style={{ backgroundColor: "#0b1931", borderWidth: 1, borderColor: "#455976", borderRadius: 8, padding: 12, gap: 8 }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 12, paddingBottom: 6 }}>
              <Text style={{ color: "#f0f2fa", fontSize: 16, fontWeight: "bold", flex: 1 }}>{sub.title || "Подписка"}</Text>
              <View role="button" onPress={() => { void action("refresh", sub.id); }}><Text style={{ color: "#9aa9c0", fontSize: 13 }}>Обновить</Text></View>
              <View role="button" onPress={() => { if (armed() === sub.id) void action("delete", sub.id); else armed.set(sub.id); }}><Text style={{ color: "#ff777b", fontSize: 13 }}>{armed() === sub.id ? "Точно?" : "Удалить"}</Text></View>
            </View>
            {(sub.items || []).length === 0 && <Text style={{ color: "#99a8bf", fontSize: 13 }}>В подписке нет поддерживаемых конфигураций.</Text>}
            {(sub.items || []).map(item => <View style={{ flexDirection: "row", alignItems: "center", gap: 8, backgroundColor: "#192133", borderRadius: 7, padding: 9, minHeight: 50 }}>
              <View style={{ flex: 1, gap: 4, minWidth: 0 }}><Text style={{ color: "#f0f2fa", fontSize: 15 }}>{item.name || "Конфигурация"}</Text><Text style={{ color: "#99a8bf", fontSize: 12 }}>{[item.transport, item.security].filter(Boolean).join(" · ") || "—"}</Text></View>
              {item.added ? <Text style={{ color: "#99a8bf", fontSize: 13 }}>✓ в списке</Text> : <View role="button" onPress={() => { void action("add", sub.id, item.id); }} style={{ backgroundColor: "#5a98f7", paddingLeft: 10, paddingRight: 10, paddingTop: 6, paddingBottom: 6, borderRadius: 7 }}><Text style={{ color: "#0b1931", fontSize: 13 }}>Добавить</Text></View>}
            </View>)}
          </View>)}
        </View></Scroll>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <Text style={{ color: "#99a8bf", fontSize: 12, flex: 1 }}>{busy() ? "Выполняется операция…" : message()}</Text>
          <View role="button" onPress={() => { page.set("profiles"); armed.set(""); }} style={{ padding: 8 }}><Text style={{ color: "#99a8bf", fontSize: 14 }}>Закрыть</Text></View>
        </View>
      </View>
    </View>;
  }

  return <View style={{ flex: 1, backgroundColor: "#10171e", padding: 16, gap: 12 }}>
    <Header />
    {page() !== "settings" && <View style={{ flex: 1, flexDirection: "row", gap: 12, minHeight: 0 }}>
      <View style={{ flex: 5, gap: 10, minWidth: 0 }}>
    <ConnectionPanel />
    <TrafficPanels />
      </View>
    <ServersPanel />
    </View>}
    {page() === "settings" && <View style={{ flexDirection: "row", gap: 8 }}><Button label="← Профили" press={() => { page.set("profiles"); void refreshProfiles(); }} /></View>}
    {page() === "settings" && <SettingsPanel />}
    <Footer />
    {page() === "subscriptions" && <SubscriptionsDialog />}
  </View>;
}
mount(App);
