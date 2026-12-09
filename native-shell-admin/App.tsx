import { mount, Scroll, Text, View } from "nsh";
import { currentWindow } from "nsh/desktop";
import { createState } from "./state";
import { ServerView } from "./ServerView";
import { Sidebar } from "./Sidebar";
import { ImportedProfiles } from "./ImportedProfiles";

function App() {
  currentWindow()?.set({ minSize: { width: 800, height: 600 } });
  const state = createState();
  const { importView, busy, log, message } = state;
  return <View style={{ flex: 1, flexDirection: "row", backgroundColor: "#0c1624" }}>
    <Sidebar state={state} />
    <Scroll style={{ flex: 1 }}><View style={{ flex: 1, gap: 16, padding: 28, maxWidth: 960 }}>{importView() ? <ImportedProfiles state={state} /> : <ServerView state={state} />}{busy() && log() ? <Scroll style={{ flex: 1 }}><Text style={{ color: "#b5c6d9" }}>{log()}</Text></Scroll> : null}
      {busy() || message() ? <View style={{ backgroundColor: "#20354b", padding: 12, borderRadius: 9 }}><Text style={{ color: "#d2ddeb" }}>{busy() ? "Выполняется…" : message()}</Text></View> : null}</View></Scroll></View>;
}
mount(App);
