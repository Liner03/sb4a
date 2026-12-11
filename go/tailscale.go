// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/sagernet/sing-box/adapter"
	"github.com/sagernet/sing-box/option"
)

// Tailscale cannot be driven through the Clash API: its login URL, backend
// state and exit-node list live in the endpoint. rootbox owns the running
// endpoint, so it publishes a small status file under runtime/ and polls a
// command file written by the CLI. Both files are root-only.
const (
	tailscaleStatusName     = "tailscale.json"
	tailscaleCommandName    = "tailscale.cmd"
	tailscaleProcessingName = "tailscale.cmd.processing"
	tailscaleResultName     = "tailscale.result"
)

type tailscaleConfig struct {
	Tag          string
	Hostname     string
	AcceptRoutes bool
	ExitNode     string
}

type tailscalePeer struct {
	StableID string   `json:"stableId"`
	Hostname string   `json:"hostname,omitempty"`
	DNSName  string   `json:"dnsName,omitempty"`
	IPs      []string `json:"ips,omitempty"`
	Online   bool     `json:"online"`
}

type tailscaleEndpoint struct {
	Tag             string          `json:"tag"`
	State           string          `json:"state"`
	AuthURL         string          `json:"authUrl,omitempty"`
	Network         string          `json:"network,omitempty"`
	MagicDNS        string          `json:"magicDns,omitempty"`
	Self            *tailscalePeer  `json:"self,omitempty"`
	ExitNode        *tailscalePeer  `json:"exitNode,omitempty"`
	ExitNodeOptions []tailscalePeer `json:"exitNodeOptions,omitempty"`
	KeyAuth         bool            `json:"keyAuth,omitempty"`
	AcceptRoutes    bool            `json:"acceptRoutes,omitempty"`
	Hostname        string          `json:"hostname,omitempty"`
	PeerCount       int             `json:"peerCount"`
}

type tailscaleStatus struct {
	UpdatedAt int64               `json:"updatedAt"`
	Endpoints []tailscaleEndpoint `json:"endpoints"`
}

type tailscaleCommand struct {
	ID        string `json:"id"`
	Endpoint  string `json:"endpoint"`
	Action    string `json:"action"`
	StableID  string `json:"stableId"`
	CreatedAt int64  `json:"createdAt"`
}

type tailscaleResult struct {
	ID    string `json:"id"`
	OK    bool   `json:"ok"`
	Error string `json:"error,omitempty"`
}

type tailscaleTracker struct {
	dir      string
	mu       sync.Mutex
	order    []string
	statuses map[string]tailscaleEndpoint
	signal   chan struct{}
}

func runTailscale(ctx context.Context, manager adapter.EndpointManager, endpoints []option.Endpoint, dir string, initialized chan<- struct{}, done chan<- struct{}) {
	defer close(done)
	configs := tailscaleConfigs(endpoints)
	if len(configs) == 0 {
		close(initialized)
		return
	}
	tracker := newTailscaleTracker(dir, configs)
	tracker.write()

	live := make(map[string]adapter.TailscaleEndpoint)
	for _, endpoint := range manager.Endpoints() {
		tailscale, ok := endpoint.(adapter.TailscaleEndpoint)
		if !ok {
			continue
		}
		if !tracker.configured(endpoint.Tag()) {
			continue
		}
		live[endpoint.Tag()] = tailscale
	}
	configured := make(map[string]tailscaleConfig, len(configs))
	for _, config := range configs {
		configured[config.Tag] = config
	}
	for tag, endpoint := range live {
		config, ok := configured[tag]
		if !ok || config.ExitNode != "" {
			continue
		}
		// `tailscale exit-node` persists the choice in tailscale's prefs. The
		// config is authoritative at startup, so clear it unless the endpoint
		// declares its own exit node.
		if err := endpoint.SetTailscaleExitNode(ctx, ""); err != nil {
			go clearTailscaleExitNode(ctx, endpoint)
		}
	}
	// The status file exists and the config's exit-node choice is applied;
	// only now let the supervisor report the core as ready.
	close(initialized)
	for tag, endpoint := range live {
		go func(tag string, endpoint adapter.TailscaleEndpoint) {
			err := endpoint.SubscribeTailscaleStatus(ctx, func(status *adapter.TailscaleEndpointStatus) {
				tracker.apply(tag, status)
			})
			if err != nil && ctx.Err() == nil {
				tracker.fail(tag)
			}
		}(tag, endpoint)
	}
	writerDone := make(chan struct{})
	go func() {
		tracker.writeLoop(ctx)
		close(writerDone)
	}()
	commandsDone := make(chan struct{})
	go func() {
		tracker.commandLoop(ctx, live)
		close(commandsDone)
	}()
	<-ctx.Done()
	// Let the in-flight status write and action finish before removing the
	// credential file; otherwise they can recreate it after cleanup.
	<-writerDone
	<-commandsDone
	clearTailscaleRuntime(dir)
}

// Some tailscale versions report "not ready" until the backend starts. Retry
// briefly so the config still wins over a persisted selection.
func clearTailscaleExitNode(ctx context.Context, endpoint adapter.TailscaleEndpoint) {
	timeout := time.NewTimer(5 * time.Second)
	defer timeout.Stop()
	ticker := time.NewTicker(250 * time.Millisecond)
	defer ticker.Stop()
	for {
		if endpoint.SetTailscaleExitNode(ctx, "") == nil {
			return
		}
		select {
		case <-ctx.Done():
			return
		case <-timeout.C:
			return
		case <-ticker.C:
		}
	}
}

func clearTailscaleRuntime(dir string) {
	for _, name := range []string{
		tailscaleCommandName,
		tailscaleProcessingName,
		tailscaleResultName,
		tailscaleStatusName,
	} {
		_ = os.Remove(filepath.Join(dir, name))
	}
	if matches, err := filepath.Glob(filepath.Join(dir, ".tailscale-*")); err == nil {
		for _, path := range matches {
			_ = os.Remove(path)
		}
	}
}

func tailscaleConfigs(endpoints []option.Endpoint) []tailscaleConfig {
	configs := make([]tailscaleConfig, 0, len(endpoints))
	for index, endpoint := range endpoints {
		if endpoint.Type != "tailscale" {
			continue
		}
		tag := endpoint.Tag
		if tag == "" {
			// sing-box tags an untagged endpoint with its index in the whole
			// endpoints array; mirror that so the CLI can still address it.
			tag = strconv.Itoa(index)
		}
		config := tailscaleConfig{Tag: tag}
		switch options := endpoint.Options.(type) {
		case option.TailscaleEndpointOptions:
			config.Hostname = options.Hostname
			config.AcceptRoutes = options.AcceptRoutes
			config.ExitNode = options.ExitNode
		case *option.TailscaleEndpointOptions:
			config.Hostname = options.Hostname
			config.AcceptRoutes = options.AcceptRoutes
			config.ExitNode = options.ExitNode
		}
		configs = append(configs, config)
	}
	return configs
}

func newTailscaleTracker(dir string, configs []tailscaleConfig) *tailscaleTracker {
	tracker := &tailscaleTracker{
		dir:      dir,
		statuses: make(map[string]tailscaleEndpoint, len(configs)),
		signal:   make(chan struct{}, 1),
	}
	for _, config := range configs {
		tracker.order = append(tracker.order, config.Tag)
		tracker.statuses[config.Tag] = tailscaleEndpoint{
			Tag:          config.Tag,
			State:        "Starting",
			Hostname:     config.Hostname,
			AcceptRoutes: config.AcceptRoutes,
		}
	}
	return tracker
}

func (t *tailscaleTracker) configured(tag string) bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	_, ok := t.statuses[tag]
	return ok
}

func (t *tailscaleTracker) fail(tag string) {
	t.mu.Lock()
	current, ok := t.statuses[tag]
	if ok {
		current.State = "Unavailable"
		t.statuses[tag] = current
	}
	t.mu.Unlock()
	t.notify()
}

func (t *tailscaleTracker) apply(tag string, status *adapter.TailscaleEndpointStatus) {
	if status == nil {
		return
	}
	next := tailscaleEndpoint{
		Tag:      tag,
		State:    status.BackendState,
		AuthURL:  status.AuthURL,
		Network:  status.NetworkName,
		MagicDNS: strings.TrimSuffix(status.MagicDNSSuffix, "."),
		Self:     tailscalePeerOf(status.Self),
		ExitNode: tailscalePeerOf(status.ExitNode),
		KeyAuth:  status.KeyAuth,
	}
	seen := make(map[string]bool)
	for _, group := range status.UserGroups {
		for _, peer := range group.Peers {
			if peer == nil {
				continue
			}
			next.PeerCount++
			if !peer.ExitNodeOption || peer.StableID == "" || seen[peer.StableID] {
				continue
			}
			seen[peer.StableID] = true
			next.ExitNodeOptions = append(next.ExitNodeOptions, *tailscalePeerOf(peer))
		}
	}
	sort.SliceStable(next.ExitNodeOptions, func(i, j int) bool {
		if next.ExitNodeOptions[i].Online != next.ExitNodeOptions[j].Online {
			return next.ExitNodeOptions[i].Online
		}
		return next.ExitNodeOptions[i].Hostname < next.ExitNodeOptions[j].Hostname
	})

	t.mu.Lock()
	if current, ok := t.statuses[tag]; ok {
		next.Hostname = current.Hostname
		next.AcceptRoutes = current.AcceptRoutes
	}
	t.statuses[tag] = next
	t.mu.Unlock()
	t.notify()
}

func tailscalePeerOf(peer *adapter.TailscalePeer) *tailscalePeer {
	if peer == nil {
		return nil
	}
	return &tailscalePeer{
		StableID: peer.StableID,
		Hostname: peer.HostName,
		DNSName:  strings.TrimSuffix(peer.DNSName, "."),
		IPs:      peer.TailscaleIPs,
		Online:   peer.Online,
	}
}

func (t *tailscaleTracker) notify() {
	select {
	case t.signal <- struct{}{}:
	default:
	}
}

func (t *tailscaleTracker) writeLoop(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.signal:
			t.write()
		}
	}
}

func (t *tailscaleTracker) write() {
	t.mu.Lock()
	status := tailscaleStatus{
		UpdatedAt: time.Now().Unix(),
		Endpoints: make([]tailscaleEndpoint, 0, len(t.order)),
	}
	for _, tag := range t.order {
		if endpoint, ok := t.statuses[tag]; ok {
			status.Endpoints = append(status.Endpoints, endpoint)
		}
	}
	t.mu.Unlock()
	data, err := json.Marshal(status)
	if err != nil {
		return
	}
	_ = writeTailscaleFile(filepath.Join(t.dir, tailscaleStatusName), data)
}

func (t *tailscaleTracker) commandLoop(ctx context.Context, endpoints map[string]adapter.TailscaleEndpoint) {
	commandPath := filepath.Join(t.dir, tailscaleCommandName)
	processingPath := filepath.Join(t.dir, tailscaleProcessingName)
	resultPath := filepath.Join(t.dir, tailscaleResultName)
	_ = os.Remove(processingPath)
	ticker := time.NewTicker(250 * time.Millisecond)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
		// Move the command out of the public path before reading it. A retry
		// can then write the same path without this loop deleting the newer
		// command after a slow action.
		if err := os.Rename(commandPath, processingPath); err != nil {
			continue
		}
		raw, err := readTailscaleCommand(processingPath)
		_ = os.Remove(processingPath)
		if err != nil {
			_ = writeTailscaleResult(resultPath, tailscaleResult{Error: "arguments_invalid"})
			continue
		}
		var command tailscaleCommand
		if json.Unmarshal(raw, &command) != nil || command.ID == "" || command.Endpoint == "" {
			_ = writeTailscaleResult(resultPath, tailscaleResult{ID: command.ID, Error: "arguments_invalid"})
			continue
		}
		if tailscaleCommandStale(command.CreatedAt, time.Now()) {
			_ = writeTailscaleResult(resultPath, tailscaleResult{ID: command.ID, Error: "tailscale_timeout"})
			continue
		}
		endpoint, ok := endpoints[command.Endpoint]
		if !ok {
			_ = writeTailscaleResult(resultPath, tailscaleResult{ID: command.ID, Error: "tailscale_not_found"})
			continue
		}
		actionCtx, cancel := context.WithTimeout(ctx, 8*time.Second)
		var actionErr error
		switch command.Action {
		case "exit_node":
			actionErr = endpoint.SetTailscaleExitNode(actionCtx, command.StableID)
		case "logout":
			actionErr = endpoint.Logout(actionCtx)
		default:
			actionErr = fmt.Errorf("unknown action")
		}
		cancel()
		result := tailscaleResult{ID: command.ID, OK: actionErr == nil}
		if actionErr != nil {
			result.Error = "tailscale_action_failed"
			fmt.Fprintln(os.Stderr, "rootbox: tailscale action failed:", actionErr)
		}
		_ = writeTailscaleResult(resultPath, result)
	}
}

// Commands older than this are rejected before execution. Keep it below the
// CLI's 20 s wait so a reported timeout really means the action did not run.
const tailscaleStaleAfter = 12 * time.Second

func tailscaleCommandStale(createdAt int64, now time.Time) bool {
	return createdAt > 0 && now.Sub(time.UnixMilli(createdAt)) > tailscaleStaleAfter
}

func readTailscaleCommand(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	raw, err := io.ReadAll(io.LimitReader(file, 8<<10+1))
	if err != nil {
		return nil, err
	}
	if len(raw) > 8<<10 {
		return nil, fmt.Errorf("tailscale command too large")
	}
	return raw, nil
}

func writeTailscaleResult(path string, result tailscaleResult) error {
	data, err := json.Marshal(result)
	if err != nil {
		return err
	}
	return writeTailscaleFile(path, data)
}

func writeTailscaleFile(path string, data []byte) error {
	dir := filepath.Dir(path)
	file, err := os.CreateTemp(dir, ".tailscale-*")
	if err != nil {
		return err
	}
	name := file.Name()
	if _, err = file.Write(data); err == nil {
		err = file.Sync()
	}
	closeErr := file.Close()
	if err == nil {
		err = closeErr
	}
	if err == nil {
		err = os.Rename(name, path)
	}
	if err != nil {
		_ = os.Remove(name)
	}
	return err
}
