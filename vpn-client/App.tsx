import { Clipboard, effect, mount, safeArea, Scroll, signal, Text, untracked, View, windowSize } from "nsh";
import { AlertDialog, Input } from "nsh/base";
import { platform } from "os";
import { Application, currentWindow, isAvailable as desktopAvailable, Tray } from "nsh/desktop";
import { Vpn } from "vpnclient/native";
import trayConnected from "./tray-connected.svg";
import trayDisconnected from "./tray-disconnected.svg";

type Profile = { kind: string; label: string; id?: string; server_id?: string; inbound_id?: number; email?: string; country?: string };
type ProfileGroup = { id: string; name: string; members: string[]; subscription: boolean };
type DetailField = { label: string; value: string; warning: boolean };
type Details = { name: string; protocol: string; added_at: number; fields: DetailField[] };
type Counters = { ts_ms: number; vpn: { up: number; down: number }; direct: { up: number; down: number } };
type Traffic = { down: number; up: number; downRate: number | null; upRate: number | null };
type Probe = { ms: number | null; udp: boolean; error: string | null };
type Page = "profiles" | "settings" | "journal";

const buttonStyle = { backgroundColor: "#2c3947", padding: 10, borderRadius: 8 };
const labelStyle = { color: "#ffffff" };
function Button(props: { label: string; press: () => void }) {
  return <View role="button" onPress={props.press} style={buttonStyle}><Text style={labelStyle}>{props.label}</Text></View>;
}
function dateText(seconds: number) {
  const d = new Date(seconds * 1000);
  return `${String(d.getDate()).padStart(2, "0")}.${String(d.getMonth() + 1).padStart(2, "0")}.${d.getFullYear()}`;
}
function bytes(n: number) { return n >= 1073741824 ? `${(n / 1073741824).toFixed(2)} ГБ` : n >= 1048576 ? `${(n / 1048576).toFixed(1)} МБ` : n >= 1024 ? `${(n / 1024).toFixed(1)} КБ` : `${Math.round(n)} Б`; }
function App() {
  const mainWindow = desktopAvailable ? currentWindow() : null;
  if (mainWindow) {
    mainWindow.set({ titleBar: { style: "hidden", height: 48 }, minSize: { width: 720, height: 600 }, closeOnPress: false });
    mainWindow.setBounds({ size: { width: 840, height: 780 } });
    // The close button (and Cmd/Ctrl+W) folds the window away instead of quitting the app.
    mainWindow.on("closePress", () => { mainWindow.minimize(); });
    Application.on("reopen", () => { mainWindow.show(); mainWindow.focus(); });
    Application.on("quitRequest", () => { void confirmAndQuit(); });
  }
  const profiles = signal<Profile[]>([]);
  const groups = signal<ProfileGroup[]>([]);
  const collapsed = signal<Record<string, boolean>>({});
  const dragging = signal("");
  const selected = signal("");
  const page = signal<Page>("profiles");
  const menuOpen = signal(false);
  // Below 640pt (phones) the two desktop panes stack into one column. The desktop window's
  // minimum width is 720, so this never triggers there.
  const compact = () => windowSize().width < 640;
  const status = signal("Загрузка…");
  const message = signal("");
  const details = signal<Details | null>(null);
  const routingDialog = signal<{ id: string; title: string } | null>(null);
  const routingText = signal("");
  const entries = signal("");
  const bittorrent = signal(false);
  const log = signal<string | null>(null);
  const logSaved = signal<string | null>(null);
  const settingsLoaded = signal(false);
  const mcpEnabled = signal(false);
  const mcpAvailable = signal(false);
  const mcpActive = signal(false);
  const proxyAvailable = signal(false);
  const proxyConnect = signal<"vpn" | "proxy">("vpn");
  const proxyPort = signal("10809");
  const proxyDirect = signal(false);
  const proxyDirectPort = signal("10810");
  const proxyRunning = signal<{ direct: number | null; vpn: number | null } | null>(null);
  const armed = signal("");
  const refreshingGroup = signal("");
  const spinAngle = signal(0);
  setInterval(() => { if (refreshingGroup()) spinAngle.set((spinAngle() + 30) % 360); }, 50);
  const traffic = signal<Record<"vpn" | "direct", Traffic> | null>(null);
  const history = signal<Record<"vpn" | "direct", [number, number][]>>({ vpn: [], direct: [] });
  const busy = signal(false);
  const probeResults = signal<Record<string, Probe>>({});
  const exitIp = signal("");
  let ipGeneration = 0;
  let lastConnected = false;
  let polling = false;
  let quitting = false;
  let lastTrayStatus = "";
  const journal = signal<{ time: string; text: string }[]>([]);
  function journalTime(): string {
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, "0");
    return `${p(d.getDate())}.${p(d.getMonth() + 1)} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  }
  function addJournal(text: string) {
    journal.set([...journal().slice(-299), { time: journalTime(), text }]);
  }
  effect(() => {
    const text = message();
    // addJournal reads and writes the journal signal; untracked, or the effect re-runs itself forever.
    if (text) untracked(() => addJournal(text));
  });
  let previous: Counters | null = null;
  const groupHeights: Record<string, number> = {};
  let dragId = "";
  let dragStartPageY = 0;
  let dragOrder: string[] = [];
  let dragHeights: Record<string, number> = {};
  let dragLastDy = 0;
  let reorderBusy = false;
  function key(p: Profile) { return p.kind === "imported" ? `imported:${p.id}` : `${p.server_id}:${p.inbound_id}:${p.email}`; }
  function dragOrderFor(dy: number, draggedId: string) {
    const others = dragOrder.filter(id => id !== draggedId);
    let before = 0;
    for (const id of dragOrder) {
      if (id === draggedId) break;
      before += dragHeights[id] ?? 60;
    }
    const center = before + (dragHeights[draggedId] ?? 60) / 2 + dy;
    let target = 0;
    let cursor = 0;
    for (const id of dragOrder) {
      const height = dragHeights[id] ?? 60;
      if (id !== draggedId && cursor + height / 2 < center) target++;
      cursor += height;
    }
    others.splice(Math.max(0, Math.min(others.length, target)), 0, draggedId);
    return others;
  }
  function applyGroupOrder(ids: string[]) {
    const current = groups();
    const byId = new Map(current.map(g => [g.id, g]));
    const next = ids.map(id => byId.get(id)).filter((g): g is ProfileGroup => Boolean(g));
    for (const g of current) if (!ids.includes(g.id)) next.push(g);
    groups.set(next);
  }
  function startGroupDrag(id: string, pageY: number) {
    if (reorderBusy) return;
    dragId = id;
    dragStartPageY = pageY;
    dragLastDy = 0;
    dragOrder = groups().map(g => g.id);
    dragHeights = {};
    for (const gid of dragOrder) dragHeights[gid] = groupHeights[gid] ?? 60;
  }
  function moveGroupDrag(pageY: number) {
    if (!dragId) return;
    // Updating a signal on grant would rebuild the handle before the first move and drop the gesture.
    if (pageY !== dragStartPageY && dragging() !== dragId) dragging.set(dragId);
    dragLastDy = pageY - dragStartPageY;
    const ids = dragOrderFor(dragLastDy, dragId);
    if (ids.join(",") !== groups().map(g => g.id).join(",")) applyGroupOrder(ids);
  }
  function endGroupDrag(pageY?: number) {
    if (!dragId) return;
    const id = dragId;
    const start = dragOrder;
    const dy = typeof pageY === "number" && Number.isFinite(pageY) ? pageY - dragStartPageY : dragLastDy;
    dragLastDy = dy;
    const ids = dragOrderFor(dy, id);
    if (ids.join(",") !== groups().map(g => g.id).join(",")) applyGroupOrder(ids);
    dragId = "";
    dragging.set("");
    const finalIds = groups().map(g => g.id);
    if (finalIds.join(",") === start.join(",")) return;
    reorderBusy = true;
    void (async () => {
      try {
        const result = await Vpn.reorderGroups(JSON.stringify(finalIds));
        if (result) { message.set(result); await refreshGroups(); }
      } catch (error) {
        message.set(`Ошибка: ${error}`);
        await refreshGroups();
      } finally { reorderBusy = false; }
    })();
  }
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
  // Windows does not draw flag emoji (pairs of regional indicators): they show as bare letters. Use a code instead.
  function flag(country?: string) {
    if (!country || !/^[a-z]{2}$/i.test(country)) return "";
    return `[${country.toUpperCase()}]`;
  }
  function textFlags(text: string) {
    return text.replace(/[\u{1F1E6}-\u{1F1FF}]{2}/gu, pair => `[${[...pair].map(c => String.fromCharCode(c.codePointAt(0)! - 0x1F1E6 + 65)).join("")}]`);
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
      addJournal(connected ? "Подключено" : "Отключено");
      if (connected) void refreshIp();
      else { ipGeneration++; exitIp.set(""); }
    }
    if (desktopAvailable && value !== lastTrayStatus) {
      lastTrayStatus = value;
      Tray.set({
        icon: value === "Подключено" ? trayConnected : trayDisconnected,
        tooltip: `VPN: ${value}`,
        onClick: () => { mainWindow?.show(); mainWindow?.focus(); },
        menu: [
          { label: "Открыть окно", onSelect: () => { mainWindow?.show(); mainWindow?.focus(); } },
          { type: "separator" },
          { label: "Выход", onSelect: () => { void confirmAndQuit(); } },
        ],
      });
    }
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
  async function refreshGroups() {
    const data = JSON.parse(await Vpn.profileGroups());
    if (data.error) { message.set(`Ошибка: ${data.error}`); return; }
    groups.set(data.groups);
  }
  function applyBrowserProxy(proxy: any) {
    if (proxy.error) { message.set(`Ошибка прокси: ${proxy.error}`); return; }
    proxyAvailable.set(proxy.available);
    if (!proxy.available) return;
    proxyConnect.set(proxy.connect === "proxy" ? "proxy" : "vpn");
    proxyPort.set(String(proxy.proxyPort)); proxyDirect.set(Boolean(proxy.directEnabled)); proxyDirectPort.set(String(proxy.directPort));
    proxyRunning.set(proxy.running ?? null);
  }
  async function openSettings() {
    settingsLoaded.set(false);
    const [data, mcp, proxy] = await Promise.all([Vpn.settings(), Vpn.mcpSettings(), Vpn.browserProxyStatus()]).then(values => values.map(value => JSON.parse(value)));
    if (data.error) { message.set(`Ошибка: ${data.error}`); return; }
    if (mcp.error) { message.set(`Ошибка MCP: ${mcp.error}`); return; }
    mcpAvailable.set(mcp.available); mcpEnabled.set(mcp.enabled); mcpActive.set(mcp.active);
    applyBrowserProxy(proxy);
    entries.set(data.bypass.entries.join("\n")); bittorrent.set(data.bypass.bittorrent);
    log.set(data.log); logSaved.set(data.log); settingsLoaded.set(true); page.set("settings");
  }
  // Saves and applies the proxy settings. Toggles call it at once, so a choice is never lost by leaving the page.
  async function saveBrowserProxy(connect = proxyConnect(), port = proxyPort(), direct = proxyDirect(), directPort = proxyDirectPort()) {
    proxyConnect.set(connect); proxyPort.set(port); proxyDirect.set(direct); proxyDirectPort.set(directPort);
    await run(async () => {
      message.set(await Vpn.setBrowserProxySettings(connect, port, direct, directPort));
      applyBrowserProxy(JSON.parse(await Vpn.browserProxyStatus()));
    });
  }
  // Only what is running: the typed ports in the settings are left alone.
  async function refreshProxyRunning() {
    try {
      const status = JSON.parse(await Vpn.browserProxyStatus());
      if (status.available) proxyRunning.set(status.running ?? null);
    } catch (error) {
      message.set(`Ошибка прокси: ${error}`);
    }
  }
  function proxyStatusText(): string {
    const r = proxyRunning();
    const parts = [r?.vpn != null ? `через VPN: 127.0.0.1:${r.vpn}` : null, r?.direct != null ? `напрямую: 127.0.0.1:${r.direct}` : null].filter(Boolean);
    return parts.length ? `Работает ${parts.join(", ")}` : "Прокси сейчас не работает";
  }
  async function run(work: () => Promise<void>) {
    if (busy()) return;
    busy.set(true);
    try { await work(); } catch (error) { message.set(`Ошибка: ${error}`); }
    finally { busy.set(false); }
  }
  async function confirmAndQuit() {
    if (quitting) return;
    quitting = true;
    try {
      const current = await Vpn.status();
      if (current === "Подключено") {
        const answer = await AlertDialog.show({
          title: "Выйти из VPN Client?",
          description: "VPN подключён. Отключить VPN и выйти?",
          actions: [
            { id: "cancel", label: "Отмена", role: "cancel" },
            { id: "quit", label: "Отключить и выйти", role: "destructive" },
          ],
        });
        if (answer.action !== "quit") { Application.cancelQuitRequest(); return; }
      }
      await Vpn.shutdown();
      Application.quit();
    } catch (error) {
      message.set(`Ошибка: ${error}`);
      Application.cancelQuitRequest();
    } finally { quitting = false; }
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
  async function openDetails(p: Profile) {
    if (!p.id) return;
    await run(async () => {
      const data = JSON.parse(await Vpn.profileDetails(p.id!));
      if (data.error) message.set(`Ошибка: ${data.error}`); else details.set(data);
    });
  }
  async function openRouting(id: string, title: string) {
    await run(async () => {
      const data = JSON.parse(await Vpn.subscriptionRouting(id));
      if (data.error) { message.set(`Ошибка: ${data.error}`); return; }
      routingText.set(data.routing ? JSON.stringify(data.routing, null, 2) : "");
      routingDialog.set({ id, title });
    });
  }
  async function saveRouting(clear: boolean) {
    const current = routingDialog();
    if (!current) return;
    await run(async () => {
      const result = await Vpn.setSubscriptionRouting(current.id, clear ? "" : routingText());
      message.set(result);
      if (!result.startsWith("Ошибка")) routingDialog.set(null);
    });
  }
  async function importClipboard() {
    await run(async () => { message.set(await Vpn.import(await Clipboard.readText())); await refreshProfiles(); await refreshGroups(); });
  }
  async function importQr() {
    await run(async () => {
      const text = await Vpn.scanQr();
      if (text.startsWith("Ошибка")) { message.set(text); return; }
      if (!text) return;
      message.set(await Vpn.import(text));
      await refreshProfiles();
      await refreshGroups();
    });
  }
  async function groupAction(action: string, id: string) {
    if (action === "refresh") refreshingGroup.set(id);
    try {
      await run(async () => { message.set(await Vpn.subscriptionAction(action, id)); armed.set(""); await refreshProfiles(); await refreshGroups(); });
    } finally {
      if (action === "refresh") refreshingGroup.set("");
    }
  }
  void Vpn.startControl().then(error => { if (error) message.set(error); });
  void Vpn.startBrowserProxy().then(error => { if (error) message.set(error); });
  void Vpn.browserProxyStatus().then(value => applyBrowserProxy(JSON.parse(value))).catch(error => message.set(`Ошибка прокси: ${error}`));
  void refreshStatus().then(() => { void refreshProfiles(); void refreshGroups(); Vpn.startProbes(); refreshProbes(); });
  setInterval(() => { void refreshStatus(); }, 1000);
  setInterval(refreshProbes, 5000);
  setInterval(() => { void refreshProxyRunning(); }, 5000);
  function Header() {
    // Windows draws its window buttons on the right, so keep the logo and version on the left there.
    const leftAligned = platform() === "windows";
    return <View desktop={{ windowDrag: true }} style={{ height: 32, flexDirection: "row", justifyContent: platform() === "android" ? "space-between" : leftAligned ? "flex-start" : "flex-end", alignItems: "center" }}>
      {platform() === "android" && <View role="button" accessibilityLabel="Меню" onPress={() => menuOpen.set(!menuOpen())} style={{ marginLeft: 2, padding: 6, gap: 4 }}>{[0, 1, 2].map(() => <View style={{ width: 18, height: 2, backgroundColor: "#cfe3f5", borderRadius: 1 }} />)}</View>}
      <View style={{ flexDirection: "row", alignItems: "center" }}>
      {leftAligned && <Text style={{ color: "#48d9ff", fontSize: 18, marginLeft: 12 }}>◉  </Text>}
      {leftAligned && <Text style={{ color: "#eef6ff", fontSize: 15, fontWeight: "bold" }}>VPN</Text>}
      {leftAligned && <Text style={{ color: "#8aa3c1", fontSize: 15 }}> CLIENT</Text>}
      <Text style={{ color: "#92a6c0", fontSize: 11, marginRight: 12, marginLeft: leftAligned ? 12 : 0 }}>{Vpn.buildVersion()}</Text>
      {!leftAligned && <Text style={{ color: "#48d9ff", fontSize: 18 }}>◉  </Text>}
      {!leftAligned && <Text style={{ color: "#eef6ff", fontSize: 15, fontWeight: "bold" }}>VPN</Text>}
      {!leftAligned && <Text style={{ color: "#8aa3c1", fontSize: 15 }}> CLIENT</Text>}
      </View>
    </View>;
  }

  // In proxy mode the status is about the proxy, not the tunnel.
  function statusLabel(): string {
    if (proxyConnect() !== "proxy") return status();
    // "Подключено" means the tunnel or the proxy: the proxy label only when the proxy is what runs.
    if (status() === "Подключено") return proxyRunning()?.vpn != null ? "Прокси подключён" : "Подключено";
    if (status() === "Отключено") return "Прокси отключён";
    return status();
  }
  function ConnectionPanel() {
    const iconColor = status() === "Подключено" ? "#b388ff" : "#62748c";
    return <View style={{ ...(compact() ? { paddingVertical: 20 } : { flex: 1 }), backgroundColor: "#101a30", backgroundImage: "linear-gradient(145deg, #242039 0%, #131c31 50%, #0c2531 100%)", borderColor: "#39435d", borderWidth: 1, borderRadius: 14, overflow: "hidden", justifyContent: "center", alignItems: "center", minHeight: 0 }}>
          <View role="button" onPress={() => { const p = profiles().find(p => key(p) === selected()); if (status() === "Подключено") { void run(async () => { message.set(await Vpn.disconnect()); await refreshStatus(); }); } else if (p) { void run(async () => { message.set(await Vpn.connect(JSON.stringify(p))); await refreshStatus(); if (lastConnected) void refreshIp(); }); } }} style={{ width: 150, height: 150, borderRadius: 75, borderWidth: 2, borderColor: status() === "Подключено" ? "#b084ff" : "#4a6178", backgroundColor: "#171a30", backgroundImage: "linear-gradient(145deg, #2d2948 0%, #14192c 85%)", boxShadow: status() === "Подключено" ? "0px 0px 30px #b084ff66" : "0px 0px 26px #54c8eb55", alignItems: "center", justifyContent: "center", gap: 6 }}>
            <View style={{ width: 38, height: 38 }}>
              <View style={{ position: "absolute", left: 4, top: 7, width: 30, height: 30, borderWidth: 3, borderRadius: 15, borderColor: iconColor, borderTopColor: "transparent" }} />
              <View style={{ position: "absolute", left: 17, top: 0, width: 3, height: 16, borderRadius: 2, backgroundColor: iconColor }} />
            </View>
            <Text style={{ color: "#ffffff", fontSize: 15 }}>{status() === "Подключено" ? "Отключить" : "Подключить"}</Text>
          </View>
          {proxyConnect() === "proxy" && <Text style={{ color: "#a8c6e8", fontSize: 12 }}>{`Кнопка подключает прокси на порту ${proxyPort()}`}</Text>}
          <View style={{ marginTop: 12 }}><Text style={{ color: status() === "Подключено" ? "#dfc5ff" : "#83b7d8", fontSize: compact() ? 16 : 19, fontWeight: "bold" }}>{statusLabel()}</Text></View>
          <View style={{ marginTop: 4 }}><Text style={{ color: "#e9f3ff" }}>{profiles().find(p => key(p) === selected()) ? `Выбрано: ${profiles().find(p => key(p) === selected())!.label}` : status() === "Подключено" ? "Активный сервер неизвестен" : "Выберите сервер"}</Text></View>
          {Boolean(exitIp()) && <View style={{ marginTop: 4 }}><Text style={{ color: "#e9f3ff" }}>IP {exitIp()}</Text></View>}
          {proxyRunning()?.direct != null && <Text style={{ color: "#7fd8c8", fontSize: 12, marginTop: 6 }}>{`Прямой прокси: 127.0.0.1:${proxyRunning()!.direct}`}</Text>}
          {proxyRunning()?.vpn != null && <Text style={{ color: "#7fd8c8", fontSize: 12 }}>{`Прокси через VPN: 127.0.0.1:${proxyRunning()!.vpn}`}</Text>}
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

  function profileRow(p: Profile) {
    return <View style={{ flexDirection: "row", alignItems: "center", borderRadius: 9, borderWidth: 1, borderColor: selected() === key(p) ? "#579e94" : "#263541", backgroundColor: selected() === key(p) ? "#203e40" : "#202d38", padding: 10, gap: 8 }}>
      <View role="button" onPress={() => { void selectProfile(p); }} style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 10 }}>
        <Text style={{ color: selected() === key(p) ? "#83d3c2" : "#566984", fontSize: 20 }}>{selected() === key(p) ? "◉" : "○"}</Text>
        <View style={{ flex: 1, gap: 3 }}><Text style={{ color: "#f1f5ff", fontSize: 15 }}>{flag(p.country)} {textFlags(p.label.split(" · ")[0])}</Text><Text style={{ color: "#9baec8", fontSize: 12 }}>{textFlags(p.label.split(" · ").slice(1).join(" · "))}</Text></View>
      </View>
      <Text style={{ color: probeResults()[key(p)]?.ms == null ? "#ff858e" : probeResults()[key(p)].ms! < 150 ? "#62d6a0" : probeResults()[key(p)].ms! < 400 ? "#f4b860" : "#ff858e", fontSize: 12 }}>{!probeResults()[key(p)] ? "Проверка…" : probeResults()[key(p)].ms == null ? (probeResults()[key(p)].udp ? "● Нет ответа ICMP" : "● Недоступен") : `● ${probeResults()[key(p)].ms} мс${probeResults()[key(p)].udp ? " · ICMP" : ""}`}</Text>
      {p.kind === "imported" && <View role="button" accessibilityLabel="Подробнее" onPress={() => { void openDetails(p); }}><Text style={{ color: "#99aac3", fontSize: 16 }}>ⓘ</Text></View>}
      <View role="button" onPress={() => { if (armed() === key(p)) { void run(async () => { message.set(await Vpn.deleteProfile(JSON.stringify(p))); armed.set(""); await refreshProfiles(); }); } else armed.set(key(p)); }}><Text style={{ color: armed() === key(p) ? "#ff858e" : "#96a5b4" }}>{armed() === key(p) ? (p.kind === "server" ? "Убрать?" : "Точно?") : "×"}</Text></View>
    </View>;
  }

  function Spinner() {
    return <View style={{ width: 14, height: 14, transform: `rotate(${spinAngle()}deg)` }}>
      <View style={{ flex: 1, borderWidth: 2, borderRadius: 7, borderColor: "#9aa9c0", borderTopColor: "transparent" }} />
    </View>;
  }

  function ServersPanel() {
    function groupMembers(members: string[]) {
      const found: Profile[] = [];
      for (const member of members) {
        const p = profiles().find(p => key(p) === member);
        if (p) found.push(p);
      }
      return found;
    }
    function mainGroupId() {
      return groups().find(g => g.name.trim().toLowerCase() === "main")?.id ?? "";
    }
    function ungroupedProfiles() {
      const assigned = new Set(groups().flatMap(g => g.members));
      return profiles().filter(p => !assigned.has(key(p)));
    }
    return <View style={{ flex: compact() ? 1 : 5, minWidth: compact() ? 0 : 300, minHeight: compact() ? 160 : 0, backgroundColor: "#19232d", borderWidth: 1, borderColor: "#303d49", borderRadius: 14, padding: 14, gap: 12 }}>
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <Text style={{ color: dragging() ? "#83d3c2" : "#f2f5ff", fontSize: 19, fontWeight: "bold" }}>{dragging() ? "Перемещение группы…" : `Конфигурации · ${profiles().length}`}</Text>
          <View role="button" onPress={() => { Vpn.probeNow(); refreshProbes(); void refreshProfiles(); }}><Text style={{ color: "#99aac3", fontSize: 13 }}>Обновить пинги</Text></View>
        </View>
        <Scroll style={{ flex: 1 }}><View style={{ gap: 10 }}>
          {groups().map(group => {
            const mainId = mainGroupId();
            const members = groupMembers(group.members);
            const visible = group.id === mainId ? [...members, ...ungroupedProfiles()] : members;
            const isCollapsed = Boolean(collapsed()[group.id]);
            return <View testID={`group-${group.id}`} onLayout={e => { groupHeights[group.id] = e.bounds.size.height; }} activeStyle={{ backgroundColor: "#203e40", borderColor: "#579e94" }} style={{ gap: 8, backgroundColor: "#141e28", borderWidth: 1, borderColor: "#263541", borderRadius: 10, padding: 9 }}>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
                <View
                  testID={`drag-${group.id}`}
                  onStartShouldSetResponder={() => true}
                  onResponderGrant={e => { startGroupDrag(group.id, e.pageY); return true; }}
                  onResponderMove={e => { moveGroupDrag(e.pageY); }}
                  onResponderRelease={e => { endGroupDrag(e.pageY); }}
                  onResponderTerminate={e => { endGroupDrag(e.pageY); }}
                  onResponderTerminationRequest={() => false}
                  activeStyle={{ backgroundColor: "#2c3947", borderRadius: 6 }}
                  style={{ paddingLeft: 2, paddingRight: 2, paddingTop: 4, paddingBottom: 4 }}
                >
                  <Text style={{ color: "#9aa9c0", fontSize: 16 }}>⠿</Text>
                </View>
                <View role="button" onPress={() => { collapsed.set({ ...collapsed(), [group.id]: !isCollapsed }); }} style={{ flex: 1, flexDirection: "row", alignItems: "center", gap: 6 }}>
                  <Text style={{ color: "#9aa9c0", fontSize: 13 }}>{isCollapsed ? "▸" : "▾"}</Text>
                  <Text style={{ color: "#f2f5ff", fontSize: 16, fontWeight: "bold" }}>{group.name}</Text>
                </View>
              </View>
              {group.subscription && <View style={{ flexDirection: "row", justifyContent: "flex-end", alignItems: "center", gap: 12 }}>
                {refreshingGroup() === group.id && <Spinner />}
                <View role="button" onPress={() => { if (refreshingGroup() !== group.id) void groupAction("refresh", group.id); }}><Text style={{ color: "#9aa9c0", fontSize: 13 }}>Обновить</Text></View>
                <View role="button" onPress={() => { void openRouting(group.id, group.name); }}><Text style={{ color: "#9aa9c0", fontSize: 13 }}>Маршрутизация</Text></View>
                <View role="button" onPress={() => { if (armed() === group.id) void groupAction("delete", group.id); else armed.set(group.id); }}><Text style={{ color: "#ff777b", fontSize: 13 }}>{armed() === group.id ? "Точно?" : "Удалить"}</Text></View>
              </View>}
              {!isCollapsed && visible.map(p => profileRow(p))}
              {!isCollapsed && visible.length === 0 && <Text style={{ color: "#99a8bf", fontSize: 13 }}>Нет конфигураций</Text>}
            </View>;
          })}
          {(() => {
            if (mainGroupId()) return null;
            const ungrouped = ungroupedProfiles();
            const isCollapsed = Boolean(collapsed()["ungrouped"]);
            return ungrouped.length > 0 && <View style={{ gap: 8, backgroundColor: "#141e28", borderWidth: 1, borderColor: "#263541", borderRadius: 10, padding: 9 }}>
              <View role="button" onPress={() => { collapsed.set({ ...collapsed(), ungrouped: !isCollapsed }); }} style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                <Text style={{ color: "#9aa9c0", fontSize: 13 }}>{isCollapsed ? "▸" : "▾"}</Text>
                <Text style={{ color: "#f2f5ff", fontSize: 16, fontWeight: "bold" }}>Без группы</Text>
              </View>
              {!isCollapsed && ungrouped.map(p => profileRow(p))}
            </View>;
          })()}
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
      <View style={{ gap: 8, backgroundColor: "#14243c", borderRadius: 9, padding: 12 }}>
        <Text style={labelStyle}>Прокси для браузера</Text>
        {proxyAvailable() ? <View style={{ gap: 8 }}>
          <Text style={{ color: "#a8c6e8" }}>Локальный SOCKS5/HTTP-прокси на 127.0.0.1. Системный VPN и системный прокси macOS не меняются.</Text>
          <Text style={labelStyle}>Кнопка «Подключить» подключает</Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
            <Button label={`${proxyConnect() === "vpn" ? "◉" : "○"} VPN`} press={() => { void saveBrowserProxy("vpn"); }} />
            <Button label={`${proxyConnect() === "proxy" ? "◉" : "○"} Прокси через выбранную конфигурацию`} press={() => { void saveBrowserProxy("proxy"); }} />
          </View>
          <Text style={labelStyle}>Порт прокси через VPN (1024–65535)</Text>
          <Input value={proxyPort()} onChange={e => proxyPort.set(e.value)} placeholder="10809" style={{ color: "#ffffff", backgroundColor: "#0b1931", padding: 10, width: 120 }} />
          <Button label={`${proxyDirect() ? "☑" : "☐"} Прямой прокси без VPN — запускать автоматически${proxyConnect() === "proxy" ? " (при прокси вместо VPN не запускается)" : ""}`} press={() => { void saveBrowserProxy(undefined, undefined, !proxyDirect()); }} />
          <Text style={labelStyle}>Порт прямого прокси (1024–65535)</Text>
          <Input value={proxyDirectPort()} onChange={e => proxyDirectPort.set(e.value)} placeholder="10810" style={{ color: "#ffffff", backgroundColor: "#0b1931", padding: 10, width: 120 }} />
          <Text style={{ color: "#92a6c0" }}>{proxyStatusText()}</Text>
          <Text style={{ color: "#92a6c0", fontSize: 12 }}>Выбор VPN или прокси, прямой прокси и порты сохраняются сразу или по кнопке «Применить порты».</Text>
          <Text style={{ color: "#92a6c0", fontSize: 12 }}>Firefox: Настройки → Прокси → Ручная настройка → SOCKS v5, 127.0.0.1 и порт; включите «Proxy DNS when using SOCKS v5». Chrome: запуск с --proxy-server=socks5://127.0.0.1:ПОРТ.</Text>
          <Button label="Применить порты" press={() => { void saveBrowserProxy(); }} />
        </View> : <Text style={{ color: "#92a6c0" }}>Прокси для браузера недоступен на этой платформе</Text>}
      </View>
      <Button label="Сохранить" press={() => { if (!settingsLoaded()) return; const lines = entries().split(/\r?\n/).map(x => x.trim()).filter(Boolean); void run(async () => { const result = await Vpn.saveSettings(JSON.stringify({ bittorrent: bittorrent(), entries: lines }), log() !== logSaved() ? (log() || "") : ""); message.set(result); if (!result.startsWith("Ошибка")) logSaved.set(log()); }); }} />
    </View></Scroll>;
  }

  function JournalPanel() {
    const entries = journal();
    return <Scroll style={{ flex: 1 }}><View style={{ gap: 6 }}>
      {entries.length === 0 && <Text style={{ color: "#92a6c0" }}>Журнал пуст</Text>}
      {entries.map(e => <View style={{ flexDirection: "row", gap: 10 }}>
        <Text style={{ color: "#5f7d99", fontSize: 12 }}>{e.time}</Text>
        <Text style={{ color: "#d7e6f5", fontSize: 13, flex: 1 }}>{e.text}</Text>
      </View>)}
    </View></Scroll>;
  }

  function Footer() {
    return <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
      {platform() !== "android" && <Text style={{ color: "#92a6c0", flex: 1 }}>{busy() ? "Выполняется операция…" : message()}</Text>}
      <Button label="Импорт из буфера" press={() => { void importClipboard(); }} />
      {platform() === "android" && <Button label="Импорт по QR" press={() => { void importQr(); }} />}
      <Button label="Журнал" press={() => page.set("journal")} />
      <Button label="Настройки" press={() => { void openSettings(); }} />
    </View>;
  }

  function RoutingDialog() {
    const current = routingDialog()!;
    return <View style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0, backgroundColor: "#000000aa", justifyContent: "center", alignItems: "center", padding: 16 }}>
      <View style={{ width: "100%", maxWidth: 620, backgroundColor: "#192133", borderColor: "#485b77", borderWidth: 1, borderRadius: 12, padding: 20, gap: 12 }}>
        <View style={{ gap: 4 }}>
          <Text style={{ color: "#f0f2fa", fontSize: 20, fontWeight: "bold" }}>Маршрутизация подписки</Text>
          <Text style={{ color: "#99a8bf", fontSize: 13 }}>{textFlags(current.title)}</Text>
        </View>
        <Text style={{ color: "#99a8bf", fontSize: 12 }}>Блок Xray для этой подписки. Если он задан, он заменяет общий routing и исключения. Пустое поле — использовать общий routing. Обновление подписки заменит блок.</Text>
        <Input multiline value={routingText()} onChange={e => routingText.set(e.value)} placeholder={'{\n  "address": "https://77.88.8.8/dns-query",\n  "domains": ["domain:ru"]\n}'} style={{ color: "#ffffff", backgroundColor: "#14243c", padding: 10, minHeight: 240 }} />
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <Button label="Сохранить" press={() => { void saveRouting(false); }} />
          <Button label="Использовать общий" press={() => { void saveRouting(true); }} />
          <View style={{ flex: 1 }} />
          <View role="button" onPress={() => { routingDialog.set(null); }} style={{ padding: 8 }}><Text style={{ color: "#99a8bf", fontSize: 14 }}>Закрыть</Text></View>
        </View>
      </View>
    </View>;
  }

  function DetailsDialog() {
    const current = details()!;
    return <View style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0, backgroundColor: "#000000aa", justifyContent: "center", alignItems: "center", padding: 16 }}>
      <View style={{ width: "100%", maxWidth: 560, backgroundColor: "#192133", borderColor: "#485b77", borderWidth: 1, borderRadius: 12, padding: 20, gap: 12 }}>
        <View style={{ gap: 4 }}>
          <Text style={{ color: "#f0f2fa", fontSize: 20, fontWeight: "bold" }}>{textFlags(current.name)}</Text>
          <Text style={{ color: "#99a8bf", fontSize: 13 }}>{current.protocol}{current.added_at ? ` · добавлена ${dateText(current.added_at)}` : ""}</Text>
        </View>
        {/* No Scroll here: a flex child inside a sized panel collapsed to zero height, so the rows were not visible. */}
        <View style={{ gap: 4 }}>
          {current.fields.map(field => <View style={{ flexDirection: "row", gap: 12, backgroundColor: "#0b1931", borderRadius: 7, paddingLeft: 9, paddingRight: 9, paddingTop: 6, paddingBottom: 6 }}>
            <Text style={{ color: "#99a8bf", fontSize: 13, width: 170 }}>{field.label}</Text>
            <Text style={{ color: field.warning ? "#ffb77a" : "#f0f2fa", fontSize: 13, flex: 1 }}>{field.value}</Text>
          </View>)}
          {current.fields.length === 0 && <Text style={{ color: "#99a8bf", fontSize: 13 }}>Параметры этой конфигурации не распознаны.</Text>}
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <Text style={{ color: "#99a8bf", fontSize: 12, flex: 1 }}>Ключи, пароли и UUID здесь не показываются.</Text>
          <View role="button" onPress={() => { details.set(null); }} style={{ padding: 8 }}><Text style={{ color: "#99a8bf", fontSize: 14 }}>Закрыть</Text></View>
        </View>
      </View>
    </View>;
  }

  // Reordering the group list replaces the handle's view, so its responder events stop after the first move;
  // the stable root touch handlers keep the drag alive and finish it on release.
  return <View onTouchMove={e => { moveGroupDrag(e.pageY); }} onTouchEnd={e => { endGroupDrag(e.pageY); }} onTouchCancel={e => { endGroupDrag(e.pageY); }} onMouseMove={e => { moveGroupDrag(e.pagePosition.y); }} onMouseUp={e => { endGroupDrag(e.pagePosition.y); }} style={{ flex: 1, backgroundColor: "#10171e", padding: 16, paddingTop: platform() === "android" ? "env(safe-area-inset-top)" : 16, gap: 12 }}>
    <Header />
    {page() === "profiles" && <View style={{ flex: 1, flexDirection: compact() ? "column" : "row", gap: 12, minHeight: 0 }}>
      <View style={compact() ? { gap: 10 } : { flex: 3, gap: 10, minWidth: 0 }}>
    <ConnectionPanel />
    {platform() !== "android" && <TrafficPanels />}
      </View>
    <ServersPanel />
    </View>}
    {page() === "settings" && <View style={{ flexDirection: "row", gap: 8 }}><Button label="← Профили" press={() => { if (proxyAvailable()) void saveBrowserProxy(); page.set("profiles"); void refreshProfiles(); }} /></View>}
    {page() === "settings" && <SettingsPanel />}
    {page() === "journal" && <View style={{ flexDirection: "row", gap: 8 }}><Button label="← Профили" press={() => page.set("profiles")} /><Button label="Очистить" press={() => journal.set([])} /></View>}
    {page() === "journal" && <JournalPanel />}
    {platform() !== "android" && <Footer />}
    {details() && <DetailsDialog />}
    {routingDialog() && <RoutingDialog />}
    {platform() === "android" && menuOpen() && <View style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0 }}>
      <View role="button" accessibilityLabel="Закрыть меню" onPress={() => menuOpen.set(false)} style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0 }} />
      <View style={{ position: "absolute", left: 12, top: safeArea().top + 44, backgroundColor: "#1b2838", borderWidth: 1, borderColor: "#3d5069", borderRadius: 10, padding: 6, gap: 6, minWidth: 210 }}>
        <Button label="Импорт из буфера" press={() => { menuOpen.set(false); void importClipboard(); }} />
        <Button label="Импорт по QR" press={() => { menuOpen.set(false); void importQr(); }} />
        <Button label="Журнал" press={() => { menuOpen.set(false); page.set("journal"); }} />
        <Button label="Настройки" press={() => { menuOpen.set(false); void openSettings(); }} />
      </View>
    </View>}
  </View>;
}
mount(App);
