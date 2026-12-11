// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/sagernet/sing-box/adapter"
	"github.com/sagernet/sing-box/option"
)

func TestTailscaleConfigsMirrorIndexTags(t *testing.T) {
	endpoints := []option.Endpoint{
		{Type: "wireguard", Tag: "wg"},
		{Type: "tailscale"},
		{Type: "tailscale", Tag: "ts", Options: option.TailscaleEndpointOptions{AcceptRoutes: true, Hostname: "phone", ExitNode: "node-1"}},
	}
	configs := tailscaleConfigs(endpoints)
	if len(configs) != 2 {
		t.Fatalf("got %d configs, want 2", len(configs))
	}
	if configs[0].Tag != "1" {
		t.Fatalf("untagged endpoint tag = %q, want index 1", configs[0].Tag)
	}
	if configs[1].Tag != "ts" || !configs[1].AcceptRoutes || configs[1].Hostname != "phone" {
		t.Fatalf("tagged endpoint lost options: %+v", configs[1])
	}
	if configs[1].ExitNode != "node-1" {
		t.Fatalf("configured exit node = %q, want node-1", configs[1].ExitNode)
	}
}

func TestTailscaleApplyFiltersSortsAndKeepsConfig(t *testing.T) {
	tracker := newTailscaleTracker(t.TempDir(), []tailscaleConfig{{
		Tag:          "ts",
		Hostname:     "configured",
		AcceptRoutes: true,
	}})
	tracker.apply("ts", &adapter.TailscaleEndpointStatus{
		BackendState:   "Running",
		NetworkName:    "example.com",
		MagicDNSSuffix: "example.ts.net.",
		Self:           &adapter.TailscalePeer{HostName: "self", TailscaleIPs: []string{"100.64.0.1"}},
		ExitNode:       &adapter.TailscalePeer{StableID: "b", HostName: "b", Online: true},
		UserGroups: []*adapter.TailscaleUserGroup{{
			Peers: []*adapter.TailscalePeer{
				{StableID: "a", HostName: "a", Online: false, ExitNodeOption: true},
				{StableID: "b", HostName: "b", Online: true, ExitNodeOption: true},
				{StableID: "b", HostName: "b", Online: true, ExitNodeOption: true},
				{StableID: "c", HostName: "c", Online: true},
			},
		}},
	})

	tracker.mu.Lock()
	endpoint := tracker.statuses["ts"]
	tracker.mu.Unlock()
	if endpoint.State != "Running" || endpoint.Network != "example.com" {
		t.Fatalf("live status not copied: %+v", endpoint)
	}
	if endpoint.MagicDNS != "example.ts.net" {
		t.Fatalf("MagicDNS suffix = %q", endpoint.MagicDNS)
	}
	if endpoint.Hostname != "configured" || !endpoint.AcceptRoutes {
		t.Fatalf("config fields were not preserved: %+v", endpoint)
	}
	if endpoint.PeerCount != 4 {
		t.Fatalf("peer count = %d, want 4", endpoint.PeerCount)
	}
	if len(endpoint.ExitNodeOptions) != 2 {
		t.Fatalf("exit options = %d, want 2", len(endpoint.ExitNodeOptions))
	}
	if endpoint.ExitNodeOptions[0].StableID != "b" || endpoint.ExitNodeOptions[1].StableID != "a" {
		t.Fatalf("exit options not online-first: %+v", endpoint.ExitNodeOptions)
	}
}

func TestTailscaleStatusFileIsPrivate(t *testing.T) {
	path := filepath.Join(t.TempDir(), tailscaleStatusName)
	if err := writeTailscaleFile(path, []byte("{}")); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if mode := info.Mode().Perm(); mode != 0o600 {
		t.Fatalf("status mode = %o, want 600", mode)
	}
}

func TestTailscaleCommandStaleness(t *testing.T) {
	now := time.UnixMilli(1_000_000)
	if tailscaleCommandStale(0, now) {
		t.Fatal("command without createdAt must not be stale")
	}
	if tailscaleCommandStale(now.UnixMilli()-int64(tailscaleStaleAfter/time.Millisecond)+1000, now) {
		t.Fatal("command inside the window marked stale")
	}
	if !tailscaleCommandStale(now.UnixMilli()-int64(tailscaleStaleAfter/time.Millisecond)-1, now) {
		t.Fatal("command past the window was not stale")
	}
}

func TestReadTailscaleCommandIsBounded(t *testing.T) {
	path := filepath.Join(t.TempDir(), tailscaleCommandName)
	if err := os.WriteFile(path, make([]byte, 8<<10+1), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := readTailscaleCommand(path); err == nil {
		t.Fatal("oversized command was accepted")
	}
}

func TestClearTailscaleRuntimeRemovesTemps(t *testing.T) {
	dir := t.TempDir()
	for _, name := range []string{
		tailscaleStatusName,
		tailscaleCommandName,
		tailscaleProcessingName,
		tailscaleResultName,
		".tailscale-123",
	} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("x"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	clearTailscaleRuntime(dir)
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Fatalf("runtime not clean: %v", entries)
	}
}
