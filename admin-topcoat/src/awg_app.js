// AmneziaWG section: mutations + install-log polling against /api/awg_*.
// Served as /awg/app.js (no build step). POSTs require the scaffold's CSRF
// header; GET /api/awg_install_log stays read-only.
(() => {
  const $ = (id) => document.getElementById(id);
  const status = (t) => { const el = $('awg-status') || $('server-status'); if (el) el.textContent = t || ''; };
  let logTimer = null, uninstallArmed = false, busy = false;

  async function api(path, body) {
    const r = await fetch(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body || {}),
    });
    const data = await r.json();
    if (!data.ok) throw new Error(data.error || ('HTTP ' + r.status));
    return data;
  }

  async function pollLog() {
    try {
      const box = $('awg-log');
      if (!box) return;
      const r = await fetch('/api/awg_install_log');
      const data = await r.json();
      const lines = (data.lines || []).join('\n');
      const stick = box.scrollTop + box.clientHeight >= box.scrollHeight - 24;
      box.hidden = false;
      box.textContent = lines;
      if (stick) box.scrollTop = box.scrollHeight;
    } catch { /* log is informational; the install result is reported separately */ }
  }
  function startLog() { stopLog(); pollLog(); logTimer = setInterval(pollLog, 700); }
  function stopLog() { if (logTimer) { clearInterval(logTimer); logTimer = null; } pollLog(); }

  function showResult(r) {
    const card = $('client-share');
    if (!card) return;
    $('client-link').value = r.link;
    $('client-qr-svg').innerHTML = '';
    const img = document.createElement('img');
    window.__awgConf = r.conf;
    img.alt = 'QR-код клиента';
    img.src = 'data:image/svg+xml;utf8,' + encodeURIComponent(r.qr_svg);
    $('client-qr-svg').append(img);
    $('client-saved-path').textContent = 'Конфиг сохранён: ' + r.path + ' (ключи секретные)';
    card.hidden = false;
  }

  async function copyText(text, what) {
    try { await navigator.clipboard.writeText(text); }
    catch {
      const t = document.createElement('textarea');
      t.value = text; document.body.append(t); t.select();
      if (!document.execCommand('copy')) { status('Не удалось скопировать — выделите текст вручную.'); t.remove(); return; }
      t.remove();
    }
    status(what + ' скопирован в буфер обмена.');
  }

  async function refreshClients(server) {
    const [clients, pins] = await Promise.all([
      api('/api/awg_clients', { id: server }).then((d) => d.clients),
      api('/api/awg_pinned', { id: server }).then((d) => d.pinned).catch(() => []),
    ]);
    const root = $('awg-clients');
    if (!root) return;
    root.replaceChildren();
    const pinned = new Set(pins);
    if (!clients.length) {
      const p = document.createElement('p');
      p.className = 'empty-state'; p.textContent = 'Нет клиентов в этом inbound-е.';
      root.append(p); return;
    }
    for (const c of clients) {
      const row = document.createElement('div'); row.className = 'client-row';
      const id = document.createElement('span'); id.className = 'client-identity'; id.textContent = c.name; id.title = c.name + ' · ' + c.address;
      const type = document.createElement('span'); type.className = 'client-type'; type.textContent = 'AmneziaWG · WARP · ' + c.address;
      const pinLabel = document.createElement('label'); pinLabel.className = 'client-pin';
      const pin = document.createElement('input'); pin.type = 'checkbox'; pin.checked = pinned.has(c.name);
      pin.addEventListener('change', async () => {
        if (busy) { pin.checked = !pin.checked; return; }
        busy = true; pin.disabled = true;
        const want = pin.checked;
        status(want ? 'Добавляем на главный экран (загружаем конфиг)…' : 'Убираем с главного экрана…');
        try { await api('/api/awg_set_pinned', { id: server, client: c.name, pinned: want }); status(want ? 'Клиент ' + c.name + ' добавлен на главный экран.' : 'Клиент ' + c.name + ' убран с главного экрана.'); }
        catch (e) { pin.checked = !want; status('Не удалось изменить отметку: ' + e.message); }
        finally { busy = false; pin.disabled = false; }
      });
      pinLabel.append(pin, document.createTextNode('На главном экране'));
      const actions = document.createElement('span'); actions.className = 'client-actions';
      const show = document.createElement('button'); show.type = 'button'; show.textContent = 'QR и ссылка';
      show.addEventListener('click', async () => {
        if (busy) return; busy = true; show.disabled = true; status('Загружаем конфиг…');
        try { const r = await api('/api/awg_client_config', { id: server, client: c.name }); showResult(r); status('Конфиг клиента ' + c.name + ' сохранён: ' + r.path); }
        catch (e) { status(e.message); } finally { busy = false; show.disabled = false; }
      });
      const del = document.createElement('button'); del.type = 'button'; del.className = 'danger'; del.textContent = 'Удалить';
      del.addEventListener('click', async () => {
        if (busy) return; busy = true; del.disabled = true;
        try { await api('/api/awg_delete_client', { id: server, client: c.name }); const card = $('client-share'); if (card) card.hidden = true; status('Клиент ' + c.name + ' удалён.'); await refreshClients(server); }
        catch (e) { status('Не удалось удалить клиента: ' + e.message); del.disabled = false; busy = false; }
      });
      actions.append(show, del); row.append(id, type, pinLabel, actions); root.append(row);
    }
  }

  function wire() {
    const install = $('awg-install');
    if (install) install.addEventListener('click', async () => {
      if (busy) return;
      const portText = $('awg-port').value.trim();
      const port = portText ? Number(portText) : null;
      if (portText && !(Number.isInteger(port) && port >= 1024 && port <= 65535)) { $('awg-install-status').textContent = 'UDP-порт: число от 1024 до 65535.'; return; }
      busy = true; install.disabled = true;
      $('awg-install-status').textContent = 'Устанавливаем AmneziaWG и WARP (1–3 минуты)…';
      startLog();
      try {
        const tools = $('awg-tools').value;
        const country = $('awg-country').value.trim() || null;
        const sshKey = $('awg-key').value.trim() || null;
        const r = await api('/api/awg_install', { name: $('awg-name').value, ssh_target: $('awg-target').value, ssh_key: sshKey, port, tools, country });
        $('awg-install-status').textContent = 'Готово: UDP ' + r.server.port + '.';
        location.href = '/awg?server=' + encodeURIComponent(r.server.id);
      } catch (e) { $('awg-install-status').textContent = 'Не удалось установить: ' + e.message; }
      finally { busy = false; install.disabled = false; stopLog(); }
    });

    const add = $('awg-add-client');
    if (add) add.addEventListener('click', async () => {
      if (busy) return;
      const name = $('awg-client-name').value.trim();
      if (!/^[A-Za-z0-9_-]{1,32}$/.test(name)) { status('Имя клиента AmneziaWG: латиница, цифры, - и _ (до 32 символов).'); return; }
      busy = true; status('Создаём клиента…');
      try {
        const r = await api('/api/awg_add_client', { id: add.dataset.server, client: name });
        showResult(r); status('Клиент создан. Конфиг сохранён: ' + r.path + '; ключи секретные.');
        await refreshClients(add.dataset.server);
      } catch (e) { status('Не удалось создать клиента: ' + e.message); } finally { busy = false; }
    });

    const un = $('awg-uninstall');
    if (un) un.addEventListener('click', async () => {
      if (busy) return;
      if (!uninstallArmed) {
        uninstallArmed = true; un.textContent = 'Точно удалить? Клиенты перестанут работать';
        setTimeout(() => { uninstallArmed = false; un.textContent = 'Удалить с сервера'; }, 5000);
        return;
      }
      busy = true; status('Удаляем AmneziaWG с сервера…');
      try { await api('/api/awg_uninstall', { id: un.dataset.server, confirm: true }); status('AmneziaWG удалён с сервера.'); location.href = '/awg'; }
      catch (e) { status('Не удалось удалить: ' + e.message); } finally { busy = false; uninstallArmed = false; }
    });

    for (const pin of document.querySelectorAll('.awg-pin')) {
      pin.addEventListener('change', async () => {
        if (busy) { pin.checked = !pin.checked; return; }
        busy = true; pin.disabled = true;
        const want = pin.checked, server = pin.dataset.server, client = pin.dataset.client;
        status(want ? 'Добавляем на главный экран (загружаем конфиг)…' : 'Убираем с главного экрана…');
        try { await api('/api/awg_set_pinned', { id: server, client, pinned: want }); status(want ? 'Клиент ' + client + ' добавлен на главный экран.' : 'Клиент ' + client + ' убран с главного экрана.'); }
        catch (e) { pin.checked = !want; status('Не удалось изменить отметку: ' + e.message); }
        finally { busy = false; pin.disabled = false; }
      });
    }
    for (const b of document.querySelectorAll('.awg-show')) {
      b.addEventListener('click', async () => {
        if (busy) return; busy = true; b.disabled = true; status('Загружаем конфиг…');
        try { const r = await api('/api/awg_client_config', { id: b.dataset.server, client: b.dataset.client }); showResult(r); status('Конфиг клиента ' + b.dataset.client + ' сохранён: ' + r.path); }
        catch (e) { status(e.message); } finally { busy = false; b.disabled = false; }
      });
    }
    for (const b of document.querySelectorAll('.awg-del')) {
      b.addEventListener('click', async () => {
        if (busy) return; busy = true; b.disabled = true;
        try { await api('/api/awg_delete_client', { id: b.dataset.server, client: b.dataset.client }); const card = $('client-share'); if (card) card.hidden = true; status('Клиент ' + b.dataset.client + ' удалён.'); location.reload(); }
        catch (e) { status('Не удалось удалить клиента: ' + e.message); b.disabled = false; busy = false; }
      });
    }

    const copyLink = $('copy-link');
    if (copyLink) copyLink.addEventListener('click', () => copyText($('client-link').value, 'Ссылка'));
    const copyConf = $('copy-conf');
    if (copyConf) copyConf.addEventListener('click', () => copyText(window.__awgConf || '', 'Конфиг'));

    const imp = $('import-add');
    if (imp) imp.addEventListener('click', async () => {
      if (busy) return; busy = true; status('Импортируем…');
      try {
        const name = $('import-name').value.trim() || null;
        const r = await api('/api/import_profiles', { text: $('import-text').value, name });
        status('Импортировано: ' + r.imported.length + '.');
        location.reload();
      } catch (e) { status('Не удалось импортировать: ' + e.message); } finally { busy = false; }
    });
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', wire);
  else wire();
})();
