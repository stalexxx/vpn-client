import { signal } from "nsh";
import { Admin } from "vpnadmin/native";
import type { ImportedProfile, SshKey, Entry, Template, Panel, Inbound, PanelClient, Awg, Client, Host } from "./types";

export function createState() {
  const exitIp = signal("");
  const probeResults = signal<Record<string,{ms:number|null;error:string|null}>>({});
  const profiles = signal<{member:string;label:string}[]>([]);
  const groups = signal<{id:string;name:string;members:string[]}[]>([]), groupName = signal(""), groupRename = signal(""), groupMember = signal(""), groupChoice = signal("");
  function refreshProbes(){ probeResults.set(JSON.parse(Admin.probeResults())); }
  async function refreshGroups() { const profileData = JSON.parse(await Admin.connectableProfiles()); if (!profileData.error) profiles.set(profileData.profiles.map((profile:any) => ({member: profile.member || `${profile.server_id}:${profile.inbound_id}:${profile.email}`, label: `${profile.server_name || "Сервер"} · ${profile.inbound_name || profile.protocol} · ${profile.email || ""}`}))); const data = JSON.parse(await Admin.groups()); if (!data.error) groups.set(data.groups); }
  const shareOwner = signal("");
  const configOwner = signal("");
  const installPanelKey = signal(true);
  const editPanelName = signal(""), panelEdit = signal(false), editPanelUrl = signal(""), editPanelToken = signal("");
  const panelTab = signal<"server" | "clients" | "inbounds" | "settings">("clients");
  const templates = JSON.parse(Admin.inboundTemplates()) as Template[];
  const template = signal(""), remark = signal(""), inboundPort = signal("443"), domain = signal(""), inboundPath = signal("/");
  const entries = signal<Entry[]>([]);
  const panels = signal<Panel[]>([]), inbounds = signal<Inbound[]>([]), panelClients = signal<PanelClient[]>([]), inboundId = signal(""), panelEmail = signal(""), shareLink = signal("");
  const awg = signal<Awg[]>([]), clients = signal<Client[]>([]), clientName = signal(""), config = signal("");
  const keys = signal<SshKey[]>([]);
  const imported = signal<ImportedProfile[]>([]), importText = signal(""), importView = signal(false), renameId = signal(""), renameValue = signal("");
  const panelUrl = signal(""), panelToken = signal(""), showPanelForm = signal(false);
  const warp = signal<boolean | null>(null), editHost = signal(false), editName = signal("");
  const armed = signal("");
  const hosts = signal<Host[]>([]), selected = signal(""), name = signal(""), target = signal(""), password = signal(""), message = signal(""), busy = signal(false), ready = signal("");
  async function refresh() {
    const data = JSON.parse(await Admin.servers());
    if (data.error) { message.set(data.error); return; }
    hosts.set(data.hosts); awg.set(data.awg); panels.set(data.panels); entries.set(data.entries);
  }
  async function refreshImported() {
    const data = JSON.parse(await Admin.importedProfiles());
    if (data.error) message.set(data.error); else imported.set(data.profiles);
  }
  async function run(action: () => Promise<string>) {
    busy.set(true);
    try { const result = JSON.parse(await action()); message.set(result.error || result.message || "Готово"); await refresh(); }
    catch (e) { message.set(String(e)); }
    finally { busy.set(false); }
  }
  void refresh();
  void Admin.sshKeys().then(result => { const data = JSON.parse(result); if (data.error) message.set(data.error); else keys.set(data.keys); });
  const log = signal("");
  const panelProgress = signal<{ running?: boolean; finished?: boolean; success?: boolean; log?: string[] }>({});
  const panelHost = signal("");
  setInterval(() => {
    if (busy() && log()) log.set(Admin.installLog());
    if (panelHost()) {
      const progress = JSON.parse(Admin.panelProgress());
      panelProgress.set(progress);
    }
  }, 1000);
  async function loadClients(id: string) {
    const result = JSON.parse(await Admin.awgClients(id));
    if (result.error) message.set(result.error); else clients.set(result.clients);
  }
  const field = { color: "#fff", backgroundColor: "#203248", padding: 12, borderRadius: 9 };
  return { editPanelName, installPanelKey, exitIp, probeResults, refreshProbes, profiles, groups, groupName, groupRename, groupMember, groupChoice, refreshGroups, panelEdit, editPanelUrl, editPanelToken, shareOwner, configOwner, panelTab, templates, template, remark, inboundPort, domain, inboundPath, entries, panels, inbounds, panelClients, inboundId, panelEmail, shareLink, awg, clients, clientName, config, keys, imported, importText, importView, renameId, renameValue, panelUrl, panelToken, showPanelForm, warp, editHost, editName, armed, hosts, selected, name, target, password, message, busy, ready, refresh, refreshImported, run, log, panelProgress, panelHost, loadClients, field };
}

export type AppState = ReturnType<typeof createState>;
