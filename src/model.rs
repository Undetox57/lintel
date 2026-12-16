use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::{Config, Rgba};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

impl Urgency {
    pub fn from_byte(value: u8) -> Self {
        match value {
            0 => Self::Low,
            2 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImageData {
    pub width: i32,
    pub height: i32,
    pub rowstride: i32,
    pub has_alpha: bool,
    pub bits_per_sample: i32,
    pub channels: i32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct IncomingNotification {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub image_path: Option<String>,
    pub summary: String,
    pub body: String,
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    pub progress: Option<u8>,
    pub sync_tag: Option<String>,
    pub transient: bool,
    pub expire_timeout: i32,
    pub image_data: Option<ImageData>,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub image_path: Option<String>,
    pub summary: String,
    pub body: String,
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    pub progress: Option<u8>,
    pub sync_tag: Option<String>,
    pub image_data: Option<ImageData>,
    pub count: u32,
    pub border_override: Option<Rgba>,
    pub background_override: Option<Rgba>,
    pub remaining: Option<Duration>,
    pub timer_started: Option<Instant>,
}

impl Notification {
    pub fn has_default_action(&self) -> bool {
        self.actions.iter().any(|(key, _)| key == "default")
    }

    pub fn button_actions(&self) -> Vec<(&str, &str)> {
        self.actions
            .iter()
            .filter(|(key, label)| key != "default" && !label.trim().is_empty())
            .take(3)
            .map(|(k, l)| (k.as_str(), l.trim()))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u32,
    pub timestamp: u64,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(skip)]
    pub actions: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSummary {
    pub id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub urgency: Urgency,
    pub count: u32,
    pub progress: Option<u8>,
    pub actions: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    pub active: usize,
    pub history: usize,
    pub dnd: bool,
}

pub struct NotificationStore {
    next_id: u32,
    active: Vec<Notification>,
    history: VecDeque<HistoryEntry>,
    dnd: bool,
    history_limit: usize,
    persist_path: Option<PathBuf>,
}

fn load_history_file(path: &Path, limit: usize) -> VecDeque<HistoryEntry> {
    if limit == 0 {
        return VecDeque::new();
    }
    let Ok(bytes) = fs::read(path) else {
        return VecDeque::new();
    };
    let Ok(mut entries) = serde_json::from_slice::<Vec<HistoryEntry>>(&bytes) else {
        return VecDeque::new();
    };
    entries.truncate(limit);
    VecDeque::from(entries)
}

impl NotificationStore {
    #[allow(dead_code)]
    pub fn new(history_limit: usize) -> Self {
        Self::with_persistence(history_limit, None)
    }

    pub fn with_persistence(history_limit: usize, persist_path: Option<PathBuf>) -> Self {
        let history = persist_path
            .as_deref()
            .map(|p| load_history_file(p, history_limit))
            .unwrap_or_else(|| VecDeque::with_capacity(history_limit));

        let max_id = history.iter().map(|e| e.id).max().unwrap_or(0);
        let next_id = max_id.wrapping_add(1).max(1);

        Self {
            next_id,
            active: Vec::new(),
            history,
            dnd: false,
            history_limit,
            persist_path,
        }
    }

    fn save_history(&self) {
        let Some(path) = &self.persist_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec(&self.history) else {
            return;
        };
        let tmp_path = path.with_extension("json.tmp");
        if fs::write(&tmp_path, bytes).is_ok() {
            let _ = fs::rename(&tmp_path, path);
        }
    }

    pub fn set_persist_path(&mut self, path: Option<PathBuf>) {
        let changed = self.persist_path != path;
        self.persist_path = path;
        if changed && self.persist_path.is_some() {
            self.save_history();
        }
    }

    pub fn set_history_limit(&mut self, limit: usize) {
        self.history_limit = limit;
        let mut trimmed = false;
        while self.history.len() > self.history_limit {
            self.history.pop_back();
            trimmed = true;
        }
        if trimmed {
            self.save_history();
        }
    }

    pub fn active(&self) -> &[Notification] {
        &self.active
    }

    pub fn active_summaries(&self) -> Vec<ActiveSummary> {
        self.active
            .iter()
            .map(|n| ActiveSummary {
                id: n.id,
                app_name: n.app_name.clone(),
                summary: n.summary.clone(),
                body: n.body.clone(),
                urgency: n.urgency,
                count: n.count,
                progress: n.progress,
                actions: n.actions.clone(),
            })
            .collect()
    }

    pub fn dnd(&self) -> bool {
        self.dnd
    }

    pub fn set_dnd(&mut self, value: bool) {
        self.dnd = value;
    }

    pub fn toggle_dnd(&mut self) -> bool {
        self.dnd = !self.dnd;
        self.dnd
    }

    pub fn status(&self) -> StatusSnapshot {
        StatusSnapshot {
            active: self.active.len(),
            history: self.history.len(),
            dnd: self.dnd,
        }
    }

    pub fn history(&self, limit: Option<usize>) -> Vec<HistoryEntry> {
        let take = limit.unwrap_or(self.history.len());
        self.history.iter().take(take).cloned().collect()
    }

    pub fn clear_history(&mut self) -> usize {
        let count = self.history.len();
        if count > 0 {
            self.history.clear();
            self.save_history();
        }
        count
    }

    pub fn remove_history(&mut self, id: u32) -> bool {
        if let Some(pos) = self.history.iter().position(|e| e.id == id) {
            self.history.remove(pos);
            self.save_history();
            true
        } else {
            false
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    fn compute_timeout(
        urgency: Urgency,
        requested_ms: i32,
        rule_override_ms: Option<u64>,
        config: &Config,
    ) -> Option<Duration> {
        if let Some(ms) = rule_override_ms {
            return if ms == 0 {
                None
            } else {
                Some(Duration::from_millis(ms))
            };
        }

        if urgency == Urgency::Critical {
            return if config.timeout_critical_ms == 0 {
                None
            } else {
                Some(Duration::from_millis(config.timeout_critical_ms))
            };
        }

        if requested_ms == 0 {
            return None;
        }

        let ms = if requested_ms > 0 {
            requested_ms as u64
        } else {
            match urgency {
                Urgency::Low => config.timeout_low_ms,
                Urgency::Normal => config.timeout_normal_ms,
                Urgency::Critical => config.timeout_critical_ms,
            }
        };

        if ms == 0 {
            None
        } else {
            Some(Duration::from_millis(ms))
        }
    }

    fn record_history(
        &mut self,
        id: u32,
        req: &IncomingNotification,
        urgency: Urgency,
        skip: bool,
    ) {
        if skip || self.history_limit == 0 {
            return;
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if let Some(existing) = self.history.iter_mut().find(|entry| entry.id == id) {
            existing.timestamp = timestamp;
            existing.app_name = req.app_name.clone();
            existing.summary = req.summary.clone();
            existing.body = req.body.clone();
            existing.urgency = urgency;
            existing.app_icon = req.app_icon.clone();
            existing.image_path = req.image_path.clone();
            existing.actions = req.actions.clone();
            existing.progress = req.progress;
            self.save_history();
            return;
        }

        while self.history.len() >= self.history_limit {
            self.history.pop_back();
        }
        self.history.push_front(HistoryEntry {
            id,
            timestamp,
            app_name: req.app_name.clone(),
            summary: req.summary.clone(),
            body: req.body.clone(),
            urgency,
            app_icon: req.app_icon.clone(),
            image_path: req.image_path.clone(),
            actions: req.actions.clone(),
            progress: req.progress,
        });
        self.save_history();
    }

    pub fn push(
        &mut self,
        req: IncomingNotification,
        config: &Config,
        now: Instant,
        hovered: bool,
    ) -> (u32, bool) {
        let rule = config.resolve_rules(&req.app_name, &req.summary, &req.body, req.urgency);
        if rule.suppress {
            let id = if req.replaces_id > 0 {
                req.replaces_id
            } else {
                self.alloc_id()
            };
            return (id, false);
        }

        let effective_urgency = rule.urgency.unwrap_or(req.urgency);
        let skip_history = req.transient || rule.skip_history;
        let bypass_dnd = effective_urgency == Urgency::Critical || rule.bypass_dnd;

        let existing_idx = if req.replaces_id > 0 {
            self.active.iter().position(|n| n.id == req.replaces_id)
        } else if let Some(tag) = &req.sync_tag {
            self.active
                .iter()
                .position(|n| n.sync_tag.as_deref() == Some(tag.as_str()))
        } else {
            None
        };

        if existing_idx.is_none()
            && req.replaces_id == 0
            && req.sync_tag.is_none()
            && config.group_duplicates
            && let Some(dup_idx) = self.active.iter().position(|n| {
                n.app_name == req.app_name
                    && n.summary == req.summary
                    && n.body == req.body
                    && n.urgency == effective_urgency
                    && n.progress == req.progress
            })
        {
            let mut notif = self.active.remove(dup_idx);
            notif.count = notif.count.saturating_add(1);
            notif.remaining = Self::compute_timeout(
                effective_urgency,
                req.expire_timeout,
                rule.timeout_ms,
                config,
            );
            notif.timer_started = if notif.remaining.is_some() && !hovered {
                Some(now)
            } else {
                None
            };
            let id = notif.id;
            self.active.insert(0, notif);
            self.record_history(id, &req, effective_urgency, skip_history);
            return (id, true);
        }

        let id = if let Some(idx) = existing_idx {
            self.active[idx].id
        } else if req.replaces_id > 0 {
            req.replaces_id
        } else {
            self.alloc_id()
        };

        self.record_history(id, &req, effective_urgency, skip_history);

        if self.dnd && !bypass_dnd && existing_idx.is_none() {
            return (id, false);
        }

        let remaining = Self::compute_timeout(
            effective_urgency,
            req.expire_timeout,
            rule.timeout_ms,
            config,
        );
        let timer_started = if remaining.is_some() && !hovered {
            Some(now)
        } else {
            None
        };

        let notif = Notification {
            id,
            app_name: req.app_name,
            app_icon: req.app_icon,
            image_path: req.image_path,
            summary: req.summary,
            body: req.body,
            actions: req.actions,
            urgency: effective_urgency,
            progress: req.progress,
            sync_tag: req.sync_tag,
            image_data: req.image_data,
            count: 1,
            border_override: rule.border_color,
            background_override: rule.background,
            remaining,
            timer_started,
        };

        if let Some(idx) = existing_idx {
            self.active[idx] = notif;
        } else {
            self.active.insert(0, notif);
        }

        (id, true)
    }

    pub fn restore(
        &mut self,
        id: Option<u32>,
        config: &Config,
        now: Instant,
        hovered: bool,
    ) -> Option<u32> {
        let entry = if let Some(target_id) = id {
            if let Some(pos) = self.active.iter().position(|a| a.id == target_id) {
                let mut notif = self.active.remove(pos);
                let rule = config.resolve_rules(
                    &notif.app_name,
                    &notif.summary,
                    &notif.body,
                    notif.urgency,
                );
                notif.remaining = Self::compute_timeout(notif.urgency, -1, rule.timeout_ms, config);
                notif.timer_started = if notif.remaining.is_some() && !hovered {
                    Some(now)
                } else {
                    None
                };
                self.active.insert(0, notif);
                return Some(target_id);
            }
            self.history.iter().find(|h| h.id == target_id)?.clone()
        } else {
            self.history
                .iter()
                .find(|h| !self.active.iter().any(|a| a.id == h.id))?
                .clone()
        };

        let rule =
            config.resolve_rules(&entry.app_name, &entry.summary, &entry.body, entry.urgency);
        let remaining = Self::compute_timeout(entry.urgency, -1, rule.timeout_ms, config);
        let timer_started = if remaining.is_some() && !hovered {
            Some(now)
        } else {
            None
        };

        let restored_id = entry.id;
        self.active.insert(
            0,
            Notification {
                id: restored_id,
                app_name: entry.app_name,
                app_icon: entry.app_icon,
                image_path: entry.image_path,
                summary: entry.summary,
                body: entry.body,
                actions: entry.actions,
                urgency: entry.urgency,
                progress: entry.progress,
                sync_tag: None,
                image_data: None,
                count: 1,
                border_override: rule.border_color,
                background_override: rule.background,
                remaining,
                timer_started,
            },
        );
        Some(restored_id)
    }

    pub fn invoke_action(
        &mut self,
        id: Option<u32>,
        action_key: Option<&str>,
    ) -> Option<(u32, String)> {
        let idx = match id {
            Some(target) => self.active.iter().position(|n| n.id == target)?,
            None => {
                if self.active.is_empty() {
                    return None;
                }
                0
            }
        };

        let chosen = if let Some(requested) = action_key {
            if self.active[idx].actions.iter().any(|(k, _)| k == requested) {
                requested.to_string()
            } else {
                return None;
            }
        } else if self.active[idx].has_default_action() {
            "default".to_string()
        } else if let Some((first_key, _)) = self.active[idx].actions.first() {
            first_key.clone()
        } else {
            return None;
        };

        let closed = self.active.remove(idx);
        Some((closed.id, chosen))
    }

    pub fn close_by_id(&mut self, id: u32) -> bool {
        if let Some(pos) = self.active.iter().position(|n| n.id == id) {
            self.active.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn dismiss(&mut self, id: Option<u32>) -> Option<u32> {
        match id {
            Some(target) => self.close_by_id(target).then_some(target),
            None => {
                if self.active.is_empty() {
                    None
                } else {
                    Some(self.active.remove(0).id)
                }
            }
        }
    }

    pub fn click_dismiss(&mut self, id: u32) -> Option<(u32, bool)> {
        let pos = self.active.iter().position(|n| n.id == id)?;
        let notif = self.active.remove(pos);
        Some((notif.id, notif.has_default_action()))
    }

    pub fn dismiss_all(&mut self) -> Vec<u32> {
        self.active.drain(..).map(|n| n.id).collect()
    }

    pub fn pause_timers(&mut self, now: Instant) {
        for notif in &mut self.active {
            if let (Some(rem), Some(started)) = (notif.remaining, notif.timer_started.take()) {
                let elapsed = now.saturating_duration_since(started);
                notif.remaining = Some(rem.saturating_sub(elapsed));
            }
        }
    }

    pub fn resume_timers(&mut self, now: Instant) {
        for notif in &mut self.active {
            if notif.remaining.is_some() && notif.timer_started.is_none() {
                notif.timer_started = Some(now);
            }
        }
    }

    pub fn expire_due(&mut self, now: Instant) -> Vec<u32> {
        const JITTER_TOLERANCE: Duration = Duration::from_millis(2);
        let mut expired = Vec::new();
        let mut i = 0;
        while i < self.active.len() {
            let is_expired = match (self.active[i].remaining, self.active[i].timer_started) {
                (Some(rem), Some(started)) => {
                    now.saturating_duration_since(started) + JITTER_TOLERANCE >= rem
                }
                _ => false,
            };
            if is_expired {
                expired.push(self.active.remove(i).id);
            } else {
                i += 1;
            }
        }
        expired
    }

    pub fn next_deadline(&self, now: Instant) -> Option<Duration> {
        let mut min_wait: Option<Duration> = None;
        for notif in &self.active {
            if let (Some(rem), Some(started)) = (notif.remaining, notif.timer_started) {
                let left = rem.saturating_sub(now.saturating_duration_since(started));
                min_wait = Some(match min_wait {
                    Some(cur) => cur.min(left),
                    None => left,
                });
            }
        }
        min_wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Rule;

    fn sample_req(app: &str, summary: &str, body: &str) -> IncomingNotification {
        IncomingNotification {
            app_name: app.to_string(),
            replaces_id: 0,
            app_icon: String::new(),
            image_path: None,
            summary: summary.to_string(),
            body: body.to_string(),
            actions: vec![("open".to_string(), "Aç".to_string())],
            urgency: Urgency::Normal,
            progress: None,
            sync_tag: None,
            transient: false,
            expire_timeout: -1,
            image_data: None,
        }
    }

    #[test]
    fn duplicate_grouping_and_restore() {
        let cfg = Config::default();
        let mut store = NotificationStore::new(10);
        let now = Instant::now();

        let (id1, shown1) = store.push(
            sample_req("Sohbet", "Yeni Mesaj", "Selam"),
            &cfg,
            now,
            false,
        );
        assert!(shown1);
        let (id2, shown2) = store.push(
            sample_req("Sohbet", "Yeni Mesaj", "Selam"),
            &cfg,
            now,
            false,
        );
        assert!(shown2);
        assert_eq!(id1, id2);
        assert_eq!(store.active().len(), 1);
        assert_eq!(store.active()[0].count, 2);

        assert_eq!(store.dismiss(None), Some(id1));
        assert!(store.active().is_empty());

        let restored = store.restore(None, &cfg, now, false);
        assert_eq!(restored, Some(id1));
        assert_eq!(store.active().len(), 1);

        let invoked = store.invoke_action(None, None);
        assert_eq!(invoked, Some((id1, "open".to_string())));
        assert!(store.active().is_empty());
    }

    #[test]
    fn dnd_and_rule_bypass() {
        let mut cfg = Config::default();
        cfg.rules.push(Rule {
            app_name: Some("Alarm".to_string()),
            bypass_dnd: Some(true),
            ..Rule::default()
        });
        cfg.rules.push(Rule {
            app_name: Some("Spam".to_string()),
            suppress: Some(true),
            ..Rule::default()
        });

        let mut store = NotificationStore::new(10);
        store.set_dnd(true);
        let now = Instant::now();

        let (_, shown_normal) = store.push(sample_req("Mail", "Bilgi", "Test"), &cfg, now, false);
        assert!(!shown_normal);
        assert_eq!(store.history(None).len(), 1);

        let (_, shown_alarm) = store.push(sample_req("Alarm", "Uyan", "07:00"), &cfg, now, false);
        assert!(shown_alarm);
        assert_eq!(store.active().len(), 1);

        let (_, shown_spam) = store.push(sample_req("Spam", "Reklam", ""), &cfg, now, false);
        assert!(!shown_spam);
        assert_eq!(store.history(None).len(), 2);
    }

    #[test]
    fn persistent_history_roundtrip_and_targeted_restore() {
        let tmp = std::env::temp_dir().join(format!("lintel-test-{}.json", std::process::id()));
        let _ = fs::remove_file(&tmp);

        let cfg = Config::default();
        let now = Instant::now();
        let (id1, id2) = {
            let mut store = NotificationStore::with_persistence(10, Some(tmp.clone()));
            let (a, _) = store.push(sample_req("AppA", "İlk", "Gövde 1"), &cfg, now, false);
            let (b, _) = store.push(sample_req("AppB", "İkinci", "Gövde 2"), &cfg, now, false);
            (a, b)
        };

        let mut reloaded = NotificationStore::with_persistence(10, Some(tmp.clone()));
        assert_eq!(reloaded.history(None).len(), 2);
        assert_eq!(reloaded.restore(Some(id1), &cfg, now, false), Some(id1));
        assert_eq!(reloaded.active()[0].summary, "İlk");
        assert!(reloaded.remove_history(id2));
        assert_eq!(reloaded.history(None).len(), 1);

        let _ = fs::remove_file(&tmp);
    }
}
