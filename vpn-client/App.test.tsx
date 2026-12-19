import { expect, open, test } from "nsh/test";

test("opens the configuration view without a subscriptions dialog", async () => {
  const app = await open("./App.tsx", {
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles: [] }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
      },
    },
  });
  expect(app.texts()).toContain("VPN");
  expect(app.texts()).toContain("Нет доступных профилей");
  expect(app.texts()).not.toContain("Подписки");
});

test("renders subscription groups with actions and ungrouped profiles", async () => {
  const calls: string[] = [];
  const reorders: string[][] = [];
  const reorderArgs: string[] = [];
  const profiles = [
    { kind: "imported", label: "a.example.com · One", id: "11111111111111111111111111111111" },
    { kind: "imported", label: "b.example.com · Two", id: "22222222222222222222222222222222" },
    { kind: "imported", label: "c.example.com · Solo", id: "33333333333333333333333333333333" },
  ];
  const groups = [
    { id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", name: "Моя подписка", members: ["imported:11111111111111111111111111111111", "imported:22222222222222222222222222222222"], subscription: true },
    { id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", name: "Другая", members: [], subscription: false },
  ];
  const app = await open("./App.tsx", {
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles }),
        "Vpn.profileGroups": () => JSON.stringify({ groups }),
        "Vpn.reorderGroups": (idsJson: string) => {
          reorderArgs.push(idsJson);
          const ids = JSON.parse(idsJson) as string[];
          reorders.push(ids);
          groups.sort((a, b) => ids.indexOf(a.id) - ids.indexOf(b.id));
          return "";
        },
        "Vpn.subscriptionAction": (action: string, id: string) => {
          calls.push(`${action}:${id}`);
          if (action === "delete") {
            const index = groups.findIndex(g => g.id === id);
            if (index >= 0) {
              const removed = groups.splice(index, 1)[0];
              for (const member of removed.members) {
                if (!member.startsWith("imported:")) continue;
                const profileId = member.slice("imported:".length);
                const profileIndex = profiles.findIndex(p => p.id === profileId);
                if (profileIndex >= 0) profiles.splice(profileIndex, 1);
              }
            }
          }
          return "ok";
        },
      },
    },
  });
  const texts = app.texts();
  expect(texts).toContain("Конфигурации · 3");
  expect(texts).toContain("Моя подписка");
  expect(texts).toContain("Другая");
  expect(texts).toContain("Без группы");
  expect(texts).toContain("Нет конфигураций");
  expect(texts.filter(t => t === "Обновить")).toHaveLength(1);
  expect(texts.filter(t => t === "Удалить")).toHaveLength(1);
  expect(texts.some(t => t.includes("c.example.com"))).toBe(true);
  expect(texts).not.toContain("Подписки");
  expect(texts).toContain("ⓘ");
  expect(texts).not.toContain("Подробнее");
  await app.press("Моя подписка");
  expect(app.texts().some(t => t.includes("a.example.com"))).toBe(false);
  expect(app.texts()).toContain("Другая");
  await app.press("Моя подписка");
  expect(app.texts().some(t => t.includes("a.example.com"))).toBe(true);
  await app.press("Без группы");
  expect(app.texts().some(t => t.includes("c.example.com"))).toBe(false);
  await app.press("Без группы");
  expect(app.texts().some(t => t.includes("c.example.com"))).toBe(true);
  await app.press("Обновить");
  expect(calls).toEqual(["refresh:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]);
  await app.drag("id:drag-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", { y: -200 });
  await app.waitUntil(() => reorders.length > 0);
  expect(reorderArgs).toHaveLength(1);
  expect(reorders).toEqual([["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]]);
  const reordered = app.texts();
  expect(reordered.indexOf("Другая")).toBeLessThan(reordered.indexOf("Моя подписка"));
  await app.press("Удалить");
  expect(calls).toEqual(["refresh:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]);
  expect(app.texts()).toContain("Точно?");
  await app.press("Точно?");
  expect(calls).toEqual([
    "refresh:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "delete:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  ]);
  await app.waitUntil(() => !app.texts().includes("Моя подписка"));
  expect(app.texts()).toContain("Конфигурации · 1");
  expect(app.texts()).toContain("Другая");
  expect(app.texts()).toContain("Без группы");
  expect(app.texts().some(t => t.includes("c.example.com"))).toBe(true);
});

test("merges ungrouped profiles into main and shows drag feedback", async () => {
  const reorders: string[][] = [];
  const profiles = [
    { kind: "imported", label: "a.example.com · One", id: "11111111111111111111111111111111" },
    { kind: "imported", label: "solo.example.com · Solo", id: "33333333333333333333333333333333" },
  ];
  const groups = [
    { id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", name: "Подписка", members: ["imported:11111111111111111111111111111111"], subscription: true },
    { id: "cccccccccccccccccccccccccccccccc", name: "main", members: [], subscription: false },
  ];
  const app = await open("./App.tsx", {
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles }),
        "Vpn.profileGroups": () => JSON.stringify({ groups }),
        "Vpn.reorderGroups": (idsJson: string) => {
          const ids = JSON.parse(idsJson) as string[];
          reorders.push(ids);
          groups.sort((a, b) => ids.indexOf(a.id) - ids.indexOf(b.id));
          return "";
        },
      },
    },
  });
  let texts = app.texts();
  expect(texts).not.toContain("Без группы");
  expect(texts).toContain("main");
  expect(texts.some(t => t.includes("solo.example.com"))).toBe(true);
  expect(texts.indexOf("main")).toBeGreaterThan(texts.indexOf("Подписка"));
  await app.dragAndHold("id:drag-cccccccccccccccccccccccccccccccc", { y: -200 });
  expect(app.texts()).toContain("Перемещение группы…");
  await app.drop();
  await app.waitUntil(() => reorders.length > 0);
  expect(reorders).toEqual([["cccccccccccccccccccccccccccccccc", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]]);
  texts = app.texts();
  expect(texts.indexOf("main")).toBeLessThan(texts.indexOf("Подписка"));
  expect(texts).not.toContain("Перемещение группы…");
  expect(texts).not.toContain("Без группы");
  expect(texts.some(t => t.includes("solo.example.com"))).toBe(true);
});

test("opens subscription routing, saves edits and can clear it", async () => {
  const saved: string[] = [];
  const profiles: any[] = [];
  const groups = [
    { id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", name: "Подписка", members: [], subscription: true },
  ];
  const app = await open("./App.tsx", {
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles }),
        "Vpn.profileGroups": () => JSON.stringify({ groups }),
        "Vpn.subscriptionRouting": (_id: string) => JSON.stringify({
          routing: { address: "https://77.88.8.8/dns-query", domains: ["domain:ru"] },
        }),
        "Vpn.setSubscriptionRouting": (_id: string, routing: string) => {
          saved.push(routing);
          return "Маршрутизация сохранена; применится при следующем подключении";
        },
      },
    },
  });
  await app.press("Маршрутизация");
  await app.waitUntil(() => app.texts().includes("Маршрутизация подписки"));
  expect(app.texts()).toContain("Использовать общий");
  await app.press("Сохранить");
  await app.waitUntil(() => saved.length === 1);
  expect(saved[0]).toContain("https://77.88.8.8/dns-query");
  expect(saved[0]).toContain("domain:ru");
  await app.waitUntil(() => !app.texts().includes("Маршрутизация подписки"));
  await app.press("Маршрутизация");
  await app.waitUntil(() => app.texts().includes("Маршрутизация подписки"));
  await app.press("Использовать общий");
  await app.waitUntil(() => saved.length === 2);
  expect(saved[1]).toBe("");
});

test("saves the proxy settings: connect target, proxy port and the direct option", async () => {
  const saved: unknown[][] = [];
  const profiles = [{ kind: "imported", label: "a.example.com · One", id: "11111111111111111111111111111111" }];
  const app = await open("./App.tsx", {
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
        "Vpn.settings": () => JSON.stringify({ bypass: { entries: [], bittorrent: false }, log: null }),
        "Vpn.mcpSettings": () => JSON.stringify({ available: false, enabled: false, active: false }),
        "Vpn.status": () => "Отключено",
        "Vpn.selectProfile": () => "",
        "Vpn.startBrowserProxy": () => "",
        // Like the bridge: the status is what was saved last.
        "Vpn.browserProxyStatus": () => {
          const [connect, port, direct, directPort] = saved.length ? saved[saved.length - 1] as [string, string, boolean, string] : ["vpn", "10809", false, "10810"];
          return JSON.stringify({ available: true, connect, proxyPort: Number(port), directEnabled: direct, directPort: Number(directPort), running: { direct: null, vpn: null } });
        },
        "Vpn.setBrowserProxySettings": (...args: unknown[]) => { saved.push(args); return "Прямой прокси работает на порту 10810"; },
      },
    },
  });
  await app.waitUntil(() => app.texts().includes("Конфигурации · 1"));
  await app.press("Настройки");
  await app.waitUntil(() => app.texts().includes("Прокси для браузера"));
  await app.press("☐ Прямой прокси без VPN — запускать автоматически");
  await app.waitUntil(() => saved.length === 1);
  await app.press("○ Прокси через выбранную конфигурацию");
  await app.waitUntil(() => saved.length === 2);
  // Every choice is saved at once, so reopening the settings keeps it. The direct option is kept even while the proxy replaces the VPN.
  expect(saved).toEqual([["vpn", "10809", true, "10810"], ["proxy", "10809", true, "10810"]]);
});

test("close button minimizes the window instead of closing the app", async () => {
  const app = await open("./App.tsx", {
    platform: "windows",
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles: [] }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
      },
    },
  });
  await app.window("main").pressClose();
  expect(app.window("main").state()?.minimized).toBe(true);
  expect(app.quit()).toBe(false);
  expect(app.windowIds()).toContain("main");
});

test("quit asks to disconnect VPN and cancels when declined", async () => {
  const shutdowns: number[] = [];
  const app = await open("./App.tsx", {
    platform: "macos",
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles: [] }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
        "Vpn.status": () => "Подключено",
        "Vpn.stats": () => JSON.stringify({}),
        "Vpn.shutdown": () => { shutdowns.push(1); return ""; },
      },
    },
  });
  app.onDialog(() => "Отмена");
  await app.quitRequest();
  expect(app.dialogs()).toHaveLength(1);
  expect(app.dialogs()[0].title).toBe("Выйти из VPN Client?");
  expect(app.dialogs()[0].buttons).toContain("Отключить и выйти");
  expect(shutdowns).toHaveLength(0);
  expect(app.quit()).toBe(false);
});

test("quit stops every local service and exits when confirmed", async () => {
  const shutdowns: number[] = [];
  const app = await open("./App.tsx", {
    platform: "macos",
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles: [] }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
        "Vpn.status": () => "Подключено",
        "Vpn.stats": () => JSON.stringify({}),
        "Vpn.shutdown": () => { shutdowns.push(1); return ""; },
      },
    },
  });
  app.onDialog(() => "Отключить и выйти");
  await app.quitRequest();
  expect(shutdowns).toHaveLength(1);
  expect(app.quit()).toBe(true);
});

test("quit stops services even when VPN is already disconnected", async () => {
  let shutdowns = 0;
  const app = await open("./App.tsx", {
    platform: "macos",
    modules: {
      "vpnclient/native": {
        "Vpn.profiles": () => JSON.stringify({ profiles: [] }),
        "Vpn.profileGroups": () => JSON.stringify({ groups: [] }),
        "Vpn.status": () => "Отключено",
        "Vpn.shutdown": () => { shutdowns++; return ""; },
      },
    },
  });
  await app.quitRequest();
  expect(app.dialogs()).toHaveLength(0);
  expect(shutdowns).toBe(1);
  expect(app.quit()).toBe(true);
});
