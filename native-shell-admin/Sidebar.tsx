import { Scroll, Text, View } from "nsh";
import type { AppState } from "./state";

export function Sidebar(props: { state: AppState }) {
  const { panelEdit, editPanelToken, shareOwner, configOwner, panelTab, inbounds, panelClients, shareLink, clients, config, importView, panelToken, showPanelForm, warp, editHost, armed, hosts, selected, password, ready, refreshImported } = props.state;

  function selectHost(id: string) {
    selected.set(id);
    panelTab.set("clients");
    panelEdit.set(false);
    editPanelToken.set("");
    importView.set(false);
    panelToken.set("");
    showPanelForm.set(false);
    warp.set(null);
    editHost.set(false);
    armed.set("");
    ready.set("");
    clients.set([]);
    config.set("");
    inbounds.set([]);
    panelClients.set([]);
    shareLink.set("");
    shareOwner.set("");
    configOwner.set("");
  }

  return <View style={{ width: 252, backgroundColor: "#101b2a", padding: 20, gap: 18 }}>
    <View style={{ gap: 4, paddingTop: 8 }}>
      <Text style={{ color: "#f4f7fb", fontSize: 20, fontWeight: "700" }}>VPN Admin</Text>
      <Text style={{ color: "#8ca0b7", fontSize: 12 }}>Серверы и подключения</Text>
    </View>
    <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
      <Text style={{ color: "#91a4ba", fontSize: 12, fontWeight: "600" }}>Серверы</Text>
      <Text style={{ color: "#71849b", fontSize: 12 }}>{hosts().length}</Text>
    </View>
    <Scroll style={{ flex: 1 }}><View style={{ gap: 6 }}>
      {hosts().map(host => <View role="button" onPress={() => selectHost(host.id)} style={{ backgroundColor: selected() === host.id && !importView() ? "#263b53" : "#172639", borderRadius: 10, padding: 12, gap: 4 }}>
        <Text style={{ color: "#f1f5fa", fontSize: 14, fontWeight: "600" }}>{host.name}</Text>
        <Text style={{ color: "#91a6be", fontSize: 12 }}>{host.ssh_target}</Text>
      </View>)}
    </View></Scroll>
    <View style={{ gap: 8 }}>
      <View role="button" onPress={() => { selected.set(""); importView.set(false); password.set(""); ready.set(""); }} style={{ backgroundColor: "#4d78db", padding: 12, borderRadius: 9 }}><Text style={{ color: "#fff", fontWeight: "600" }}>+ Добавить сервер</Text></View>
      <View role="button" onPress={() => { importView.set(!importView()); if (!importView()) return; selected.set(""); void refreshImported(); }} style={{ backgroundColor: importView() ? "#263b53" : "#1c2c3f", padding: 12, borderRadius: 9 }}><Text style={{ color: "#d8e3f0" }}>Импорт конфигурации</Text></View>
    </View>
  </View>;
}
