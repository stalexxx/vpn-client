import { expect, open, test } from "nsh/test";

test("opens profile and subscription views", async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain("VPN");
  await app.press("Подписки");
  expect(app.texts()).toContain("Закрыть");
  await app.press("Закрыть");
  expect(app.texts()).toContain("VPN");
});
