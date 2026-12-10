// Package engine exposes Xray's Android TUN lifecycle to VpnService.
package engine

import (
	"os"
	"strconv"
	"strings"

	"github.com/xtls/xray-core/core"
	_ "github.com/xtls/xray-core/main/distro/all"
)

var instance *core.Instance

// Calls are serialized by XrayService.
func Start(config string, fd int, assetDir string) error {
	if err := os.Setenv("XRAY_TUN_FD", strconv.Itoa(fd)); err != nil {
		return err
	}
	defer os.Unsetenv("XRAY_TUN_FD")
	if err := os.Setenv("XRAY_LOCATION_ASSET", assetDir); err != nil {
		return err
	}
	parsed, err := core.LoadConfig("json", strings.NewReader(config))
	if err != nil {
		return err
	}
	// Parse before stopping the active instance so malformed profiles do not interrupt it.
	Stop()
	next, err := core.New(parsed)
	if err != nil {
		return err
	}
	if err := next.Start(); err != nil {
		next.Close()
		return err
	}
	instance = next
	return nil
}

func Stop() {
	if instance != nil {
		instance.Close()
		instance = nil
	}
}
