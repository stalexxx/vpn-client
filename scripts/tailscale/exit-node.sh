#!/bin/bash
# Ставит Tailscale и включает этот хост как exit node.
# Env:
#   TS_AUTHKEY   auth key для неинтерактивного входа; без него `tailscale up` печатает URL и ждёт
#   TS_HOSTNAME  имя ноды в tailnet (по умолчанию exit-<локальный IPv4, точки -> дефисы>)
#   TS_SSH=1     дополнительно включить Tailscale SSH (по умолчанию выключен)
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=l
trap 'rc=$?; echo "ERROR: строка ${BASH_LINENO[0]:-$LINENO}, код $rc" >&2' ERR
fail(){ echo "ERROR $*" >&2; exit 4; }

[ "$(id -u)" = 0 ] || fail "запускать от root"
command -v systemctl >/dev/null || fail "нужен systemd"
[ -e /dev/net/tun ] || fail "нет /dev/net/tun — Tailscale не сможет создать интерфейс"
command -v apt-get >/dev/null || fail "поддерживаются только Debian/Ubuntu (нет apt-get)"

if [ -z "${TS_HOSTNAME:-}" ]; then
  ip4=$(ip -4 -o addr show dev eth0 scope global 2>/dev/null | awk '{sub(/\/.*/, "", $4); print $4; exit}' || true)
  [ -n "$ip4" ] || ip4=$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for (i=1;i<=NF;i++) if ($i=="src") {print $(i+1); exit}}' || true)
  [ -n "$ip4" ] || fail "не удалось определить IPv4; задайте TS_HOSTNAME"
  TS_HOSTNAME=exit-${ip4//./-}
fi
echo "== exit node: $TS_HOSTNAME"

if ! command -v tailscale >/dev/null; then
  echo "== установка Tailscale"
  installer=$(mktemp)
  trap 'rm -f "$installer"' EXIT
  curl -fsSL --retry 3 --connect-timeout 10 https://tailscale.com/install.sh -o "$installer" || fail "не удалось скачать установщик Tailscale"
  sh "$installer" || fail "установка Tailscale не удалась"
  rm -f "$installer"
fi
systemctl enable --now tailscaled || fail "не удалось запустить tailscaled"

echo "== IP forwarding"
cat > /etc/sysctl.d/99-tailscale-exit-node.conf <<'EOF'
net.ipv4.ip_forward = 1
net.ipv6.conf.all.forwarding = 1
EOF
sysctl -q --system

args=(--advertise-exit-node --accept-dns=false --hostname="$TS_HOSTNAME")
if [ "${TS_SSH:-0}" = 1 ]; then args+=(--ssh=true); else args+=(--ssh=false); fi

# Вывод `tailscale status --json` форматирован с пробелом после двоеточия, поэтому ищем с `[[:space:]]*`.
if tailscale status --json 2>/dev/null | grep -Eq '"BackendState":[[:space:]]*"Running"'; then
  echo "== нода уже в tailnet: применяю настройки"
  tailscale set "${args[@]}"
elif [ -n "${TS_AUTHKEY:-}" ]; then
  echo "== подключение по auth key"
  tailscale up "${args[@]}" --auth-key="$TS_AUTHKEY"
else
  echo "== нужна авторизация: откройте ссылку из вывода tailscale up"
  tailscale up "${args[@]}"
fi

tailscale ip -4 >/dev/null || fail "нода не подключилась к tailnet"
tailscale status
echo "== готово. Дальше в https://login.tailscale.com/admin/machines:"
echo "   1) $TS_HOSTNAME -> Edit route settings -> Use as exit node"
echo "   2) $TS_HOSTNAME -> Disable key expiry (нода должна работать постоянно)"
