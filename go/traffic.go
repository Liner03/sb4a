// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"syscall"
	"time"

	"github.com/sagernet/sing-box/experimental/v2rayapi"
	"github.com/sagernet/sing-box/option"
)

const statsPrefix = "WANBOX_STATS:"

type sampler struct {
	stats         *v2rayapi.StatsService
	totalTx       int64
	totalRx       int64
	totalDirectTx int64
	totalDirectRx int64
}

type sample struct {
	Tag      string `json:"tag"`
	Tx       int64  `json:"tx"`
	Rx       int64  `json:"rx"`
	DirectTx int64  `json:"directTx"`
	DirectRx int64  `json:"directRx"`
}

// QueryStats resets the counters, so every routed tag is read once per sample.
// The returned value is the delta since the previous sample; the caller
// accumulates it so the app sees totals and can derive a rate.
func (s *sampler) query(tags []string, direction string) int64 {
	var bytes int64
	for _, tag := range tags {
		resp, err := s.stats.GetStats(context.Background(), &v2rayapi.GetStatsRequest{
			Name:   fmt.Sprintf("outbound>>>%s>>>traffic>>>%s", tag, direction),
			Reset_: true,
		})
		if err == nil && resp.Stat != nil {
			bytes += resp.Stat.Value
		}
	}
	return bytes
}

func (s *sampler) report(ctx context.Context, outbounds []option.Outbound, endpoints []option.Endpoint, stopPath string, supervisorPID int) {
	proxy, direct := splitOutboundTags(outbounds, endpoints)
	tag := ""
	if len(proxy) > 0 {
		tag = proxy[0]
	} else if len(direct) > 0 {
		tag = direct[0]
	}
	ticker := time.NewTicker(1 * time.Second) // same cadence as the supervisor's STATS_MIN_INTERVAL
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			if _, err := os.Stat(stopPath); err == nil || syscall.Kill(supervisorPID, 0) != nil {
				syscall.Kill(os.Getpid(), syscall.SIGTERM)
				return
			}
			s.totalTx += s.query(proxy, "uplink")
			s.totalRx += s.query(proxy, "downlink")
			s.totalDirectTx += s.query(direct, "uplink")
			s.totalDirectRx += s.query(direct, "downlink")
			payload, err := json.Marshal(sample{
				Tag:      tag,
				Tx:       s.totalTx,
				Rx:       s.totalRx,
				DirectTx: s.totalDirectTx,
				DirectRx: s.totalDirectRx,
			})
			if err == nil {
				fmt.Println(statsPrefix + string(payload))
			}
		}
	}
}

// splitOutboundTags keeps rule-selected outbounds visible, not only the main
// proxy alias. The stats service counts the routed outbound once, so detour
// hops are not summed twice.
func splitOutboundTags(outbounds []option.Outbound, endpoints []option.Endpoint) (proxy, direct []string) {
	seen := map[string]bool{}
	add := func(tag string, isDirect bool) {
		if tag == "" || seen[tag] {
			return
		}
		seen[tag] = true
		if isDirect {
			direct = append(direct, tag)
		} else {
			proxy = append(proxy, tag)
		}
	}
	for _, outbound := range outbounds {
		add(outbound.Tag, outbound.Type == "direct")
	}
	for _, endpoint := range endpoints {
		add(endpoint.Tag, false)
	}
	return proxy, direct
}

func outboundTags(outbounds []option.Outbound, endpoints []option.Endpoint) []string {
	proxy, direct := splitOutboundTags(outbounds, endpoints)
	return append(proxy, direct...)
}
