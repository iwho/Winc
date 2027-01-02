//! agy / codex Agent 额度探测与快照汇总。

use crate::*;

impl WincAdeShell {
    pub(crate) fn has_connected_backend(sessions: &[ShellAgentSession], backend: Backend) -> bool {
        sessions
            .iter()
            .any(|s| backend_from_key(s.backend_key) == backend)
    }

    pub(crate) fn drain_agy_quota_probe(&mut self) -> bool {
        let mut changed = false;
        while let Ok(res) = self.agy_probe_rx.try_recv() {
            self.agy_probe_in_flight = false;
            match res {
                Ok(snap) => {
                    self.agy_quota_cache = Some(snap);
                }
                Err(err) => {
                    let existing_buckets = self
                        .agy_quota_cache
                        .as_ref()
                        .map(|s| s.buckets.clone())
                        .unwrap_or_default();
                    self.agy_quota_cache = Some(AgentQuotaSnapshot {
                        backend: Backend::Antigravity,
                        tier: None,
                        buckets: existing_buckets,
                        updated_at: now_secs(),
                        error: Some(err),
                    });
                }
            }
            changed = true;
        }
        changed
    }

    pub(crate) fn maybe_spawn_agy_quota_probe(&mut self, sessions: &[ShellAgentSession], force: bool) {
        if self.agy_probe_in_flight || !Self::has_connected_backend(sessions, Backend::Antigravity)
        {
            return;
        }
        let due = force
            || self
                .agy_last_probe_at
                .is_none_or(|t| t.elapsed() >= AGY_QUOTA_REFRESH_INTERVAL);
        if !due {
            return;
        }
        self.agy_probe_in_flight = true;
        self.agy_last_probe_at = Some(Instant::now());
        let tx = self.agy_probe_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = probe_agy_quota(None);
            let _ = tx.send(result);
            wake.wake();
        });
    }

    pub(crate) fn drain_codex_quota_probe(&mut self) -> bool {
        let mut changed = false;
        while let Ok(res) = self.codex_probe_rx.try_recv() {
            self.codex_probe_in_flight = false;
            match res {
                Ok(snap) => {
                    self.codex_quota_cache = Some(snap);
                }
                Err(err) => {
                    let existing_buckets = self
                        .codex_quota_cache
                        .as_ref()
                        .map(|s| s.buckets.clone())
                        .unwrap_or_default();
                    self.codex_quota_cache = Some(AgentQuotaSnapshot {
                        backend: Backend::Codex,
                        tier: None,
                        buckets: existing_buckets,
                        updated_at: now_secs(),
                        error: Some(err),
                    });
                }
            }
            changed = true;
        }
        changed
    }

    pub(crate) fn maybe_spawn_codex_quota_probe(
        &mut self,
        host_quotas: &[winc_app::shell::ShellAgentQuota],
        force: bool,
    ) {
        if self.codex_probe_in_flight {
            return;
        }
        let host_has_live = host_quotas
            .iter()
            .any(|q| q.backend_key == Backend::Codex.key() && !q.windows.is_empty());
        if !force && host_has_live {
            return;
        }
        let due = force
            || self
                .codex_last_probe_at
                .is_none_or(|t| t.elapsed() >= AGY_QUOTA_REFRESH_INTERVAL);
        if !due {
            return;
        }
        self.codex_probe_in_flight = true;
        self.codex_last_probe_at = Some(Instant::now());
        let tx = self.codex_probe_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = probe_codex_quota(None);
            let _ = tx.send(result);
            wake.wake();
        });
    }

    pub(crate) fn build_connected_quotas(
        &self,
        sessions: &[ShellAgentSession],
        host_quotas: &[winc_app::shell::ShellAgentQuota],
        order: [Backend; 4],
    ) -> Vec<AgentQuotaSnapshot> {
        let mut connected = BTreeSet::new();
        for s in sessions {
            connected.insert(s.backend_key);
        }
        for q in host_quotas {
            if !q.windows.is_empty() || q.tier.is_some() {
                connected.insert(q.backend_key);
            }
        }
        if self
            .codex_quota_cache
            .as_ref()
            .is_some_and(|s| !s.buckets.is_empty())
        {
            connected.insert(Backend::Codex.key());
        }
        let now = now_secs();
        let mut out = Vec::new();
        for backend in order {
            if !connected.contains(backend.key()) {
                continue;
            }
            if backend == Backend::Antigravity
                && let Some(cached) = &self.agy_quota_cache
            {
                out.push(cached.clone());
                continue;
            }
            if let Some(hq) = host_quotas.iter().find(|q| q.backend_key == backend.key()) {
                let mut buckets: Vec<QuotaBucket> = hq
                    .windows
                    .iter()
                    .map(|w| QuotaBucket {
                        group: backend.name().to_owned(),
                        label: format_window_label(w.minutes),
                        window_minutes: w.minutes,
                        remaining_pct: w.remaining.clamp(0.0, 100.0),
                        resets_at: w.resets_at,
                        note: None,
                    })
                    .collect();
                let mut error = None;
                if buckets.is_empty()
                    && backend == Backend::Codex
                    && let Some(cached) = &self.codex_quota_cache
                {
                    buckets = cached.buckets.clone();
                    if buckets.is_empty() {
                        error = cached.error.clone();
                    }
                }
                buckets.sort_by_key(|b| b.window_minutes);
                out.push(AgentQuotaSnapshot {
                    backend,
                    tier: hq.tier.clone(),
                    buckets,
                    updated_at: now,
                    error,
                });
            } else if backend == Backend::Codex
                && let Some(cached) = &self.codex_quota_cache
            {
                out.push(cached.clone());
            } else {
                out.push(AgentQuotaSnapshot {
                    backend,
                    tier: None,
                    buckets: Vec::new(),
                    updated_at: now,
                    error: None,
                });
            }
        }
        out
    }
}
