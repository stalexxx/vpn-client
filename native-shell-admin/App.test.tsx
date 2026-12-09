import { expect, open, test } from "nsh/test";

test("opens the server creation view", async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain("Серверы");
  expect(app.texts()).toContain("Новый сервер");
  expect(app.texts()).toContain("Добавить");
});

test("opens imported profiles and returns to server creation", async () => {
  const app = await open("./App.tsx");
  await app.press("Импорт конфигурации");
  expect(app.texts()).toContain("Импортированные профили");
  await app.press("+ Добавить сервер");
  expect(app.texts()).toContain("Новый сервер");
});
