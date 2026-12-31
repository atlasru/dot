use std::{collections::{HashMap, HashSet}, fs, path::{Path, PathBuf}, sync::Mutex};

use crate::{
    diagnostics::PingResult,
    model::{
        AppPreferences, AppTheme, GroupView, NodeEditView, NodeLatency, NodeSortMode, PersistedState,
        SelectionView, SubscriptionGroup, SubscriptionRefreshResult, ProxyNode,
    },
    node_sort::sort_nodes,
    subscription_diff,
    subscription_identity::SubscriptionIdentity,
};

pub struct Store { path: PathBuf, inner: Mutex<PersistedState> }

impl Store {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| format!("failed to create data directory: {e}"))?; }
        let mut state = if path.exists() {
            let bytes = fs::read(&path).map_err(|e| format!("failed to read state: {e}"))?;
            serde_json::from_slice(&bytes).map_err(|e| format!("failed to parse state: {e}"))?
        } else { PersistedState::default() };
        state.preferences.advanced.validate()?;
        let mut migrated = false;
        for group in &mut state.groups {
            match &group.hwid {
                Some(identity) => identity.validate()?,
                None => { group.hwid = Some(SubscriptionIdentity::generate()?); migrated = true; }
            }
        }
        normalize_selection(&mut state);
        prune_runtime_metadata(&mut state);
        let store = Self { path, inner: Mutex::new(state) };
        if migrated {
            let guard = store.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
            store.save_locked(&guard)?;
        }
        Ok(store)
    }

    pub fn groups(&self) -> Vec<GroupView> {
        self.groups_with_results(&HashMap::new())
    }

    pub fn groups_with_results(&self, live: &HashMap<String, PingResult>) -> Vec<GroupView> {
        let state = self.inner.lock().expect("store poisoned");
        state.groups.iter().map(|group| build_group_view(&state, group, live)).collect()
    }

    pub fn selection(&self) -> SelectionView {
        let s = self.inner.lock().expect("store poisoned");
        SelectionView { group_id: s.selected_group_id.clone(), node_id: s.selected_node_id.clone() }
    }

    pub fn preferences(&self) -> AppPreferences { self.inner.lock().expect("store poisoned").preferences.clone() }

    pub fn set_advanced(&self, settings: crate::settings::AdvancedSettings) -> Result<AppPreferences,String> {
        self.patch_advanced(None,settings)
    }
    pub fn patch_advanced(&self, base: Option<&crate::settings::AdvancedSettings>, settings: crate::settings::AdvancedSettings) -> Result<AppPreferences,String> {
        settings.validate()?;
        self.transaction(|s| {
            s.preferences.advanced=if let Some(base)=base { crate::settings::merge_settings(&s.preferences.advanced,base,&settings)? } else { settings };
            Ok(())
        })?;
        Ok(self.preferences())
    }
    pub fn set_auto_node(&self, enabled: bool) -> Result<(),String> {
        self.transaction(|s| { s.preferences.advanced.auto_node=enabled; Ok(()) })
    }
    pub fn clear_diagnostics(&self) -> Result<(),String> {
        self.transaction(|s| { s.diagnostics.clear(); s.latencies.clear(); Ok(()) })
    }
    pub fn record_diagnostic(&self, id: &str, result: crate::diagnostics::PingResult) -> Result<(),String> {
        self.transaction(|s| {
            if !s.groups.iter().any(|g| g.nodes.iter().any(|n| n.id==id)) { return Err("node no longer exists".into()); }
            if result.compatible(&s.preferences.advanced.ping) { s.diagnostics.insert(id.to_string(),result); }
            Ok(())
        })
    }
    pub fn record_diagnostics(&self, results: HashMap<String, PingResult>) -> Result<(), String> {
        if results.is_empty() { return Ok(()); }
        self.transaction(|state| {
            let valid_ids: HashSet<_> = state.groups.iter().flat_map(|g| g.nodes.iter().map(|n| n.id.as_str())).collect();
            let settings = &state.preferences.advanced.ping;
            state.diagnostics.extend(results.into_iter().filter(|(id, result)| {
                valid_ids.contains(id.as_str()) && result.compatible(settings)
            }));
            Ok(())
        })
    }
    pub fn auto_selection(&self, group_id: &str) -> Result<SelectionView,String> {
        let guard=self.inner.lock().map_err(|_| "store lock poisoned")?;
        let settings=&guard.preferences.advanced;
        if !settings.ping.method.proxy() { return Err("AUTO requires Via Proxy GET/HEAD diagnostics".into()); }
        let group=guard.groups.iter().find(|g|g.id==group_id).ok_or("subscription not found")?;
        let best=group.nodes.iter().filter(|n| !settings.auto_excluded.contains(&n.id)).filter_map(|n|guard.diagnostics.get(&n.id).filter(|r| r.verified(&settings.ping)).and_then(|r|r.latency_ms).map(|ms|(n,ms))).filter(|(_,ms)|settings.auto_max_latency_ms==0 || *ms<=settings.auto_max_latency_ms).min_by_key(|(_,ms)|*ms).map(|(n,_)|n.id.clone()).ok_or("AUTO has no recently verified proxy; run diagnostics first")?;
        drop(guard); self.set_selection(group_id,&best)
    }

    pub fn set_theme(&self, theme: AppTheme) -> Result<AppPreferences, String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        s.preferences.theme = theme;
        self.save_locked(&s)?;
        *guard = s.clone();
        Ok(s.preferences.clone())
    }

    pub fn set_close_to_tray(&self, enabled: bool) -> Result<AppPreferences, String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        s.preferences.close_to_tray = enabled;
        self.save_locked(&s)?;
        *guard = s.clone();
        Ok(s.preferences.clone())
    }

    pub fn set_sort_mode(&self, group_id: &str, mode: NodeSortMode) -> Result<GroupView, String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        if !s.groups.iter().any(|group| group.id == group_id) { return Err("subscription group not found".into()); }
        s.sort_modes.insert(group_id.to_string(), mode);
        self.save_locked(&s)?;
        *guard = s.clone();
        let group = s.groups.iter().find(|group| group.id == group_id).expect("group checked above");
        Ok(build_group_view(&s, group, &HashMap::new()))
    }

    pub fn set_selection(&self, group_id: &str, node_id: &str) -> Result<SelectionView, String> { self.set_selection_mode(group_id,node_id,false) }
    pub fn set_manual_selection(&self, group_id: &str, node_id: &str) -> Result<SelectionView, String> { self.set_selection_mode(group_id,node_id,true) }
    fn set_selection_mode(&self, group_id: &str, node_id: &str, manual: bool) -> Result<SelectionView, String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        let valid = s.groups.iter().any(|g| g.id == group_id && g.nodes.iter().any(|n| n.id == node_id));
        if !valid { return Err("selected node does not exist in subscription group".into()); }
        s.selected_group_id = Some(group_id.into());
        s.selected_node_id = Some(node_id.into());
        if manual { s.preferences.advanced.auto_node=false; }
        self.save_locked(&s)?;
        *guard = s.clone();
        Ok(SelectionView { group_id: s.selected_group_id.clone(), node_id: s.selected_node_id.clone() })
    }

    pub fn selected_node(&self) -> Result<ProxyNode, String> {
        let s = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let group_id = s.selected_group_id.as_deref().ok_or("no subscription group selected")?;
        let node_id = s.selected_node_id.as_deref().ok_or("no node selected")?;
        s.groups.iter().find(|g| g.id == group_id).and_then(|g| g.nodes.iter().find(|n| n.id == node_id)).cloned().ok_or_else(|| "selected node no longer exists".into())
    }

    pub fn upsert_group(&self, mut group: SubscriptionGroup) -> Result<GroupView, String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        let id = group.id.clone();
        if group.hwid.is_none() {
            group.hwid = Some(s.groups.iter().find(|g| g.id == id).and_then(|g| g.hwid.clone()).map(Ok).unwrap_or_else(SubscriptionIdentity::generate)?);
        }
        group.hwid.as_ref().expect("identity initialized").validate()?;
        if let Some(existing) = s.groups.iter_mut().find(|g| g.id == id) { *existing = group; } else { s.groups.push(group); }
        normalize_selection(&mut s);
        prune_runtime_metadata(&mut s);
        self.save_locked(&s)?;
        *guard = s.clone();
        s.groups.iter().find(|g| g.id == id).map(|group| build_group_view(&s, group, &HashMap::new())).ok_or_else(|| "subscription group disappeared after save".into())
    }

    pub fn apply_refresh(&self, group_id: &str, nodes: Vec<ProxyNode>, updated_at_ms: u64) -> Result<SubscriptionRefreshResult, String> {
        self.refresh_transaction(group_id, nodes, updated_at_ms, None)
    }

    pub fn apply_source_refresh(&self, group_id: &str, nodes: Vec<ProxyNode>, updated_at_ms: u64, name: String, url: String, hwid: SubscriptionIdentity) -> Result<SubscriptionRefreshResult, String> {
        hwid.validate()?;
        self.refresh_transaction(group_id, nodes, updated_at_ms, Some((name, url, hwid)))
    }

    fn refresh_transaction(&self, group_id: &str, nodes: Vec<ProxyNode>, updated_at_ms: u64, source: Option<(String, String, SubscriptionIdentity)>) -> Result<SubscriptionRefreshResult, String> {
        if nodes.is_empty() { return Err("subscription contains no usable nodes".into()); }
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut s = guard.clone();
        let index = s.groups.iter().position(|g| g.id == group_id).ok_or("subscription group not found")?;
        if let Some((name, url, hwid)) = source {
            if s.groups.iter().any(|g| g.id != group_id && g.url == url) { return Err("this subscription URL already exists".into()); }
            s.groups[index].name = name;
            s.groups[index].url = url;
            s.groups[index].hwid = Some(hwid);
        }
        let old_nodes = s.groups[index].nodes.clone();
        let diff = subscription_diff::calculate(&old_nodes, &nodes);

        let selected_replacement = if s.selected_group_id.as_deref() == Some(group_id) {
            s.selected_node_id.as_deref().and_then(|old_id| diff.replacement_for(old_id)).map(|node| node.id.clone())
        } else { None };

        let selected_node_removed = s.selected_group_id.as_deref() == Some(group_id)
            && s.selected_node_id.is_some() && selected_replacement.is_none();
        let old_favorites: Vec<String> = old_nodes.iter().filter(|n| s.favorites.contains(&n.id)).map(|n| n.id.clone()).collect();
        for old_id in old_favorites {
            if let Some(node) = diff.replacement_for(&old_id) { s.favorites.insert(node.id.clone()); }
        }
        let old_exclusions:Vec<_>=old_nodes.iter().filter(|n|s.preferences.advanced.auto_excluded.contains(&n.id)).map(|n|n.id.clone()).collect();
        for id in old_exclusions { if let Some(node)=diff.replacement_for(&id) { s.preferences.advanced.auto_excluded.insert(node.id.clone()); } }
        let old_latencies: Vec<(String, NodeLatency)> = old_nodes.iter().filter_map(|node| s.latencies.get(&node.id).cloned().map(|latency| (node.id.clone(), latency))).collect();
        for (old_id, latency) in old_latencies {
            if let Some(replacement) = diff.replacement_for(&old_id) {
                s.latencies.insert(replacement.id.clone(), NodeLatency {
                    node_id: replacement.id.clone(),
                    latency_ms: latency.latency_ms,
                    failed: latency.failed,
                    tested_at_ms: latency.tested_at_ms,
                });
            }
        }

        let retained: Vec<_> = diff.unchanged.iter().map(|m|(&m.before,&m.after)).chain(diff.edited.iter().filter(|e|e.changed_fields.iter().all(|f|f=="name")).map(|e|(&e.before,&e.after))).filter_map(|(before,after)|s.diagnostics.get(&before.id).cloned().map(|r|(after.id.clone(),r))).collect();
        for (id,result) in retained { s.diagnostics.insert(id,result); }
        s.groups[index].nodes = nodes;
        s.groups[index].updated_at_ms = updated_at_ms;
        if let Some(replacement_id) = selected_replacement {
            s.selected_node_id = Some(replacement_id);
        }
        normalize_selection(&mut s);
        prune_runtime_metadata(&mut s);
        self.save_locked(&s)?;
        *guard = s.clone();

        let group = build_group_view(&s, &s.groups[index], &HashMap::new());
        Ok(SubscriptionRefreshResult {
            group,
            added: diff.added.iter().map(Into::into).collect(),
            deleted: diff.deleted.iter().map(Into::into).collect(),
            edited: diff.edited.iter().map(|edit| NodeEditView {
                before: (&edit.before).into(),
                after: (&edit.after).into(),
                changed_fields: edit.changed_fields.clone(),
            }).collect(),
            unchanged: diff.unchanged.len(),
            selected_node_removed,
        })
    }

    #[cfg(test)]
    pub fn record_latency(&self, node_id: &str, latency_ms: Option<u64>, failed: bool, tested_at_ms: u64) -> Result<(), String> {
        let settings=self.preferences().advanced.ping;
        let result=crate::diagnostics::PingResult { method:settings.method,latency_ms,tested_at_ms,success:!failed,error:None,url:Some(settings.url.clone()),samples:latency_ms.into_iter().collect(),attempts_succeeded:if failed {0} else {1},active_tunnel:false,settings };
        self.record_diagnostic(node_id,result)
    }

    pub fn group_url(&self, group_id: &str) -> Result<String, String> {
        self.inner.lock().map_err(|_| "store lock poisoned".to_string())?.groups.iter().find(|g| g.id == group_id).map(|g| g.url.clone()).ok_or_else(|| "subscription group not found".into())
    }

    pub fn subscription_source(&self, group_id: &str) -> Result<(String, SubscriptionIdentity), String> {
        let state = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let group = state.groups.iter().find(|g| g.id == group_id).ok_or("subscription group not found")?;
        let hwid = group.hwid.clone().ok_or("subscription identity is missing")?;
        Ok((group.url.clone(), hwid))
    }

    pub fn group_nodes(&self, group_id: &str) -> Result<Vec<ProxyNode>, String> {
        self.inner.lock().map_err(|_| "store lock poisoned".to_string())?.groups.iter().find(|g| g.id == group_id).map(|g| g.nodes.clone()).ok_or_else(|| "subscription group not found".into())
    }

    pub fn unmeasured_nodes(&self, group_id: &str) -> Result<Vec<ProxyNode>, String> {
        let state = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let group = state.groups.iter().find(|group| group.id == group_id).ok_or("subscription group not found")?;
        let settings = &state.preferences.advanced.ping;
        let now = crate::diagnostics::now_ms();
        Ok(group.nodes.iter().filter(|node| {
            !state.diagnostics.get(&node.id).is_some_and(|result| result.current_at(settings, now))
        }).cloned().collect())
    }

    pub fn node(&self, group_id: &str, node_id: &str) -> Result<ProxyNode, String> {
        let s = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        s.groups.iter().find(|g| g.id == group_id).and_then(|g| g.nodes.iter().find(|n| n.id == node_id)).cloned().ok_or_else(|| "node not found".into())
    }

    pub fn edit_group(&self, group_id: &str, name: String, url: String, hwid: SubscriptionIdentity) -> Result<(), String> {
        hwid.validate()?;
        self.transaction(|s| {
            if !url.is_empty() && s.groups.iter().any(|g| g.id != group_id && g.url == url) {
                return Err("this subscription URL already exists".into());
            }
            let group = s.groups.iter_mut().find(|g| g.id == group_id).ok_or("subscription group not found")?;
            if group.url != url { group.updated_at_ms = 0; }
            group.name = name;
            group.url = url;
            group.hwid = Some(hwid);
            Ok(())
        })
    }

    pub fn remove_group(&self, group_id: &str) -> Result<(), String> {
        self.transaction(|s| {
            if !s.groups.iter().any(|g| g.id == group_id) { return Err("subscription group not found".into()); }
            s.groups.retain(|g| g.id != group_id);
            normalize_selection(s);
            prune_runtime_metadata(s);
            Ok(())
        })
    }

    pub fn set_favorite(&self, node_id: &str, enabled: bool) -> Result<(), String> {
        self.transaction(|s| {
            if !s.groups.iter().any(|g| g.nodes.iter().any(|n| n.id == node_id)) { return Err("node not found".into()); }
            if enabled { s.favorites.insert(node_id.into()); } else { s.favorites.remove(node_id); }
            Ok(())
        })
    }

    pub fn set_refresh_policy(&self, on_start: bool, hours: u32) -> Result<AppPreferences, String> {
        if ![0, 1, 6, 12, 24].contains(&hours) { return Err("unsupported refresh interval".into()); }
        self.transaction(|s| {
            s.preferences.refresh_on_start = on_start;
            s.preferences.refresh_interval_hours = hours;
            Ok(())
        })?;
        Ok(self.preferences())
    }

    fn transaction(&self, change: impl FnOnce(&mut PersistedState) -> Result<(), String>) -> Result<(), String> {
        let mut guard = self.inner.lock().map_err(|_| "store lock poisoned".to_string())?;
        let mut next = guard.clone();
        change(&mut next)?;
        self.save_locked(&next)?;
        *guard = next;
        Ok(())
    }

    fn save_locked(&self, state: &PersistedState) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| format!("failed to serialize state: {e}"))?;
        let temp = self.path.with_extension("json.tmp");
        let mut file = fs::File::create(&temp).map_err(|e| format!("failed to create state temp file: {e}"))?;
        use std::io::Write;
        file.write_all(&bytes).map_err(|e| format!("failed to write state: {e}"))?;
        file.sync_all().map_err(|e| format!("failed to flush state: {e}"))?;
        replace_file(&temp, &self.path)
    }
}

fn build_group_view(state: &PersistedState, group: &SubscriptionGroup, live: &HashMap<String, PingResult>) -> GroupView {
    let mut view = GroupView::from(group);
    view.sort_mode = state.sort_modes.get(&group.id).copied().unwrap_or_default();
    let now = crate::diagnostics::now_ms();
    let settings = &state.preferences.advanced.ping;
    for node in &mut view.nodes {
        node.favorite = state.favorites.contains(&node.id);
        if let Some(result) = live.get(&node.id).filter(|r| r.current_at(settings, now))
            .or_else(|| state.diagnostics.get(&node.id).filter(|r| r.current_at(settings, now))) {
            node.latency_ms=result.latency_ms;
            node.latency_failed = !result.success && !result.unavailable();
            node.diagnostic=Some(result.clone());
        }
    }
    sort_nodes(&mut view.nodes, view.sort_mode);
    view
}

fn normalize_selection(s: &mut PersistedState) {
    let valid = s.selected_group_id.as_deref().zip(s.selected_node_id.as_deref()).is_some_and(|(gid, nid)| s.groups.iter().any(|g| g.id == gid && g.nodes.iter().any(|n| n.id == nid)));
    if valid { return; }
    if let Some((gid, nid)) = s.groups.iter().find_map(|g| g.nodes.first().map(|n| (g.id.clone(), n.id.clone()))) {
        s.selected_group_id = Some(gid);
        s.selected_node_id = Some(nid);
    } else {
        s.selected_group_id = None;
        s.selected_node_id = None;
    }
}

fn prune_runtime_metadata(s: &mut PersistedState) {
    let valid_node_ids: std::collections::HashSet<String> = s.groups.iter().flat_map(|group| group.nodes.iter().map(|node| node.id.clone())).collect();
    let valid_group_ids: std::collections::HashSet<String> = s.groups.iter().map(|group| group.id.clone()).collect();
    s.preferences.advanced.auto_excluded.retain(|id|valid_node_ids.contains(id));
    s.favorites.retain(|id| valid_node_ids.contains(id));
    s.diagnostics.retain(|node_id, _| valid_node_ids.contains(node_id));
    s.latencies.retain(|node_id, _| valid_node_ids.contains(node_id));
    s.sort_modes.retain(|group_id, _| valid_group_ids.contains(group_id));
}

#[cfg(windows)]
fn replace_file(source: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let src: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
    if ok == 0 { return Err(format!("failed to commit state: {}", std::io::Error::last_os_error())); }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(source: &Path, target: &Path) -> Result<(), String> {
    fs::rename(source, target).map_err(|e| format!("failed to commit state: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hysteria2::parse_hysteria2;
    #[test]
    fn old_state_without_preferences_or_node_metadata_migrates() {
        let state: PersistedState = serde_json::from_str(r#"{"groups":[]}"#).unwrap();
        assert_eq!(state.preferences.theme, AppTheme::Amoled);
        assert!(state.preferences.close_to_tray);
        assert!(state.latencies.is_empty());
        assert!(state.sort_modes.is_empty());
    }

    #[test]
    fn v030_state_roundtrip_preserves_user_metadata() {
        let old_node = crate::vless::parse_vless("vless://test@example.com:443?security=tls#old").unwrap();
        let mut legacy = serde_json::to_value(&old_node).unwrap();
        legacy.as_object_mut().unwrap().remove("proxy_config");
        let id = old_node.id.clone();
        let old_state = serde_json::json!({
            "groups": [{"id":"group", "name":"saved", "url":"https://example.com/sub",
                "updated_at_ms": 123, "nodes":[legacy]}],
            "selected_group_id": "group", "selected_node_id": id,
            "favorites": [id], "latencies": {(id.clone()): {"node_id": id, "latency_ms": 42, "failed": false, "tested_at_ms": 12}},
            "sort_modes": {"group": "delay"},
            "preferences": {"theme": "matrix", "close_to_tray": false, "refresh_on_start": true, "refresh_interval_hours": 6}
        });
        let mut state: PersistedState = serde_json::from_value(old_state).unwrap();
        assert_eq!(state.groups[0].nodes[0].protocol(), "VLESS");
        state.groups[0].nodes.push(parse_hysteria2("hy2://pass@other.example#hy2").unwrap());
        let reopened: PersistedState = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(reopened.selected_node_id, Some(id.clone()));
        assert!(reopened.favorites.contains(&id));
        assert_eq!(reopened.latencies[&id].latency_ms, Some(42));
        assert_eq!(reopened.sort_modes["group"], NodeSortMode::Delay);
        assert!(reopened.preferences.refresh_on_start);
        assert_eq!(reopened.groups[0].nodes[1].protocol(), "HY2");
    }
}

#[cfg(test)]
mod subscription_management_tests {
    use super::*;
    use crate::vless::parse_vless;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Fixture { store: Store, dir: PathBuf }
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("dot-store-{}-{}-{}", std::process::id(), crate::refresh::now_ms(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let store = Store::open(dir.join("state.json")).unwrap();
            Self { store, dir }
        }
    }
    impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); } }
    fn node(name: &str) -> ProxyNode { parse_vless(&format!("vless://test@example.com:443?security=tls&type=tcp#{name}")).unwrap() }
    fn group(id: &str, nodes: Vec<ProxyNode>) -> SubscriptionGroup {
        SubscriptionGroup { id: id.into(), name: id.into(), url: format!("https://example.invalid/{id}"), updated_at_ms: 1, nodes, hwid: None }
    }
    #[test]
    fn delay_sort_and_missing_tests_ignore_expired_future_and_incompatible_results() {
        let f = Fixture::new();
        let stale = node("stale");
        let fresh = node("fresh");
        let future = node("future");
        let wrong_method = node("wrong-method");
        let unavailable = node("unavailable");
        f.store.upsert_group(group("a", vec![
            stale.clone(), fresh.clone(), future.clone(), wrong_method.clone(), unavailable.clone()
        ])).unwrap();
        f.store.set_sort_mode("a", NodeSortMode::Delay).unwrap();
        let mut advanced = f.store.preferences().advanced;
        advanced.ping.method = crate::settings::PingMethod::ProxyHead;
        f.store.set_advanced(advanced).unwrap();
        let settings = f.store.preferences().advanced.ping;
        let c = std::sync::atomic::AtomicBool::new(false);
        let mut expired_result = crate::diagnostics::measure(&settings, false, &c, || Ok(1));
        expired_result.tested_at_ms = expired_result.tested_at_ms.saturating_sub(900_000);
        f.store.record_diagnostic(&stale.id, expired_result.clone()).unwrap();
        let current_result = crate::diagnostics::measure(&settings, false, &c, || Ok(12));
        f.store.record_diagnostic(&fresh.id, current_result.clone()).unwrap();
        let mut future_result = current_result.clone();
        future_result.tested_at_ms += 60_000;
        f.store.record_diagnostic(&future.id, future_result).unwrap();
        let mut alternate = settings.clone();
        alternate.method = crate::settings::PingMethod::Tcp;
        let other_result = crate::diagnostics::measure(&alternate, false, &c, || Ok(2));
        // An incompatible result is never stored, or projected from the live batch.
        f.store.record_diagnostic(&wrong_method.id, other_result.clone()).unwrap();
        let unsupported = crate::diagnostics::measure(&settings, false, &c, || {
            Err("HEAD unsupported by test server".into())
        });
        f.store.record_diagnostic(&unavailable.id, unsupported).unwrap();

        let live = HashMap::from([(fresh.id.clone(), expired_result), (wrong_method.id.clone(), other_result)]);
        let groups = f.store.groups_with_results(&live);
        let nodes = &groups[0].nodes;
        assert_eq!(nodes[0].id, fresh.id);
        assert_eq!(nodes[0].latency_ms, Some(12));
        let unsupported_node = nodes.iter().find(|n| n.id == unavailable.id).unwrap();
        assert!(unsupported_node.diagnostic.is_some());
        assert!(unsupported_node.latency_ms.is_none() && !unsupported_node.latency_failed);
        for id in [&stale.id, &future.id, &wrong_method.id] {
            let view = nodes.iter().find(|n| &n.id == id).unwrap();
            assert!(view.diagnostic.is_none() && view.latency_ms.is_none() && !view.latency_failed);
        }
        let missing: HashSet<_> = f.store.unmeasured_nodes("a").unwrap().into_iter().map(|n| n.id).collect();
        assert_eq!(missing, HashSet::from([stale.id.clone(), future.id.clone(), wrong_method.id.clone()]));
        assert_eq!(f.store.auto_selection("a").unwrap().node_id.as_deref(), Some(fresh.id.as_str()));
    }
    #[test]
    fn refresh_preserves_selection_favorites_latency_and_shared_metadata() {
        let f = Fixture::new();
        let old = node("old"); let new = node("new");
        f.store.upsert_group(group("a", vec![old.clone()])).unwrap();
        f.store.upsert_group(group("b", vec![old.clone()])).unwrap();
        f.store.set_selection("a", &old.id).unwrap();
        f.store.set_favorite(&old.id, true).unwrap();
        let mut prefs=f.store.preferences().advanced; prefs.auto_excluded.insert(old.id.clone()); f.store.set_advanced(prefs).unwrap();
        f.store.record_latency(&old.id, Some(42), false, crate::diagnostics::now_ms()).unwrap();
        let result = f.store.apply_refresh("a", vec![new.clone()], 3).unwrap();
        assert!(!result.selected_node_removed);
        assert_eq!(f.store.selection().node_id.as_deref(), Some(new.id.as_str()));
        for g in f.store.groups() { assert!(g.nodes[0].favorite); assert_eq!(g.nodes[0].latency_ms, Some(42)); }
        let reopened = Store::open(f.dir.join("state.json")).unwrap();
        assert!(reopened.groups()[0].nodes[0].favorite);
        assert_eq!(result.edited.len(), 1);
        assert!(reopened.preferences().advanced.auto_excluded.contains(&new.id));
    }
    #[test]
    fn deleted_selection_is_reported_and_last_group_clears_metadata() {
        let f = Fixture::new(); let old = node("old");
        f.store.upsert_group(group("a", vec![old.clone()])).unwrap();
        f.store.set_favorite(&old.id, true).unwrap();
        let other = parse_vless("vless://test@other.example:443?security=tls#other").unwrap();
        let result = f.store.apply_refresh("a", vec![other.clone()], 2).unwrap();
        assert!(result.selected_node_removed);
        assert_eq!(f.store.selection().node_id.as_deref(), Some(other.id.as_str()));
        f.store.remove_group("a").unwrap();
        assert!(f.store.groups().is_empty());
        assert!(f.store.selection().node_id.is_none());
        assert!(f.store.inner.lock().unwrap().favorites.is_empty());
    }
    #[test]
    fn invalid_refresh_and_duplicate_source_preserve_disk_and_memory() {
        let f = Fixture::new();
        f.store.upsert_group(group("a", vec![node("old")])).unwrap();
        f.store.upsert_group(group("b", vec![node("other")])).unwrap();
        let before = fs::read(f.dir.join("state.json")).unwrap();
        assert!(f.store.apply_refresh("a", vec![], 2).is_err());
        assert!(f.store.apply_source_refresh("a", vec![node("new")], 2, "changed".into(), "https://example.invalid/b".into(), SubscriptionIdentity::generate().unwrap()).is_err());
        assert_eq!(fs::read(f.dir.join("state.json")).unwrap(), before);
        assert_eq!(f.store.groups()[0].name, "a");
    }
    #[test]
    fn write_failure_does_not_change_live_state() {
        let f = Fixture::new(); let n = node("old");
        f.store.upsert_group(group("a", vec![n.clone()])).unwrap();
        fs::create_dir(f.dir.join("state.json.tmp")).unwrap();
        assert!(f.store.set_favorite(&n.id, true).is_err());
        assert!(f.store.remove_group("a").is_err());
        assert!(!f.store.groups()[0].nodes[0].favorite);
        assert_eq!(f.store.groups().len(), 1);
    }
    #[test]
    fn source_edit_is_atomic_and_refresh_policy_persists() {
        let f = Fixture::new();
        f.store.upsert_group(group("a", vec![node("old")])).unwrap();
        let result = f.store.apply_source_refresh("a", vec![node("new")], 50, "new group".into(), "https://example.invalid/new".into(), SubscriptionIdentity::generate().unwrap()).unwrap();
        assert_eq!(result.group.id, "a");
        assert_eq!(result.group.name, "new group");
        assert_eq!(f.store.group_url("a").unwrap(), "https://example.invalid/new");
        f.store.set_refresh_policy(true, 6).unwrap();
        assert!(f.store.set_refresh_policy(false, 2).is_err());
        let reopened = Store::open(f.dir.join("state.json")).unwrap();
        assert!(reopened.preferences().refresh_on_start);
        assert_eq!(reopened.preferences().refresh_interval_hours, 6);
    }

    #[test]
    fn identities_persist_and_editing_or_regenerating_a_preserves_b() {
        let f = Fixture::new();
        let a = f.store.upsert_group(group("a", vec![node("A")])).unwrap();
        let b = f.store.upsert_group(group("b", vec![node("B")])).unwrap();
        assert_ne!(a.hwid, b.hwid);
        assert_eq!(Store::open(f.dir.join("state.json")).unwrap().groups()[0].hwid, a.hwid);
        let custom = SubscriptionIdentity::parse("ABC123-existing-Value==".into()).unwrap();
        f.store.edit_group("a", "a".into(), f.store.group_url("a").unwrap(), custom.clone()).unwrap();
        assert_eq!(f.store.subscription_source("a").unwrap().1, custom);
        assert_eq!(f.store.groups()[1].hwid, b.hwid);
        let regenerated = SubscriptionIdentity::generate().unwrap();
        f.store.edit_group("a", "a".into(), f.store.group_url("a").unwrap(), regenerated.clone()).unwrap();
        let reopened = Store::open(f.dir.join("state.json")).unwrap();
        assert_eq!(reopened.subscription_source("a").unwrap().1, regenerated);
        assert_eq!(reopened.groups()[1].hwid, b.hwid);
        f.store.apply_refresh("a", vec![node("renamed")], 3).unwrap();
        assert_eq!(f.store.subscription_source("a").unwrap().1, regenerated);
    }

    #[test]
    fn legacy_migration_is_saved_once_without_changing_nodes_credentials_or_urls() {
        let f = Fixture::new();
        f.store.upsert_group(group("a", vec![node("A")])).unwrap();
        f.store.upsert_group(group("b", vec![node("B")])).unwrap();
        let path = f.dir.join("state.json");
        let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for group in legacy["groups"].as_array_mut().unwrap() { group.as_object_mut().unwrap().remove("hwid"); }
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let reopened = Store::open(path.clone()).unwrap();
        let after = fs::read(&path).unwrap();
        let migrated: serde_json::Value = serde_json::from_slice(&after).unwrap();
        for (before, after) in legacy["groups"].as_array().unwrap().iter().zip(migrated["groups"].as_array().unwrap()) {
            for field in ["id", "name", "url", "nodes", "updated_at_ms"] { assert_eq!(before[field], after[field]); }
        }
        assert_ne!(reopened.groups()[0].hwid, reopened.groups()[1].hwid);
        assert_eq!(reopened.groups()[0].hwid, Store::open(path.clone()).unwrap().groups()[0].hwid);
        assert_eq!(fs::read(&path).unwrap(), after);
    }

    #[test]
    fn failed_migration_or_invalid_saved_identity_never_overwrites_legacy_file() {
        let f = Fixture::new();
        f.store.upsert_group(group("a", vec![node("A")])).unwrap();
        let path = f.dir.join("state.json");
        let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy["groups"][0].as_object_mut().unwrap().remove("hwid");
        let before = serde_json::to_vec(&legacy).unwrap();
        fs::write(&path, &before).unwrap();
        fs::create_dir(path.with_extension("json.tmp")).unwrap();
        assert!(Store::open(path.clone()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        let reopened = Store::open(path.clone()).unwrap();
        assert!(reopened.groups()[0].hwid.is_some());
        legacy["groups"][0]["hwid"] = serde_json::json!("bad\r\nvalue");
        let invalid = serde_json::to_vec(&legacy).unwrap();
        fs::write(&path, &invalid).unwrap();
        assert!(Store::open(path.clone()).is_err());
        assert_eq!(fs::read(&path).unwrap(), invalid);
    }

    #[test]
    fn failed_identity_edit_keeps_disk_and_live_identity_unchanged() {
        let f = Fixture::new();
        let original = f.store.upsert_group(group("a", vec![node("A")])).unwrap();
        let before = fs::read(f.dir.join("state.json")).unwrap();
        fs::create_dir(f.dir.join("state.json.tmp")).unwrap();
        let next = SubscriptionIdentity::generate().unwrap();
        assert!(f.store.edit_group("a", "changed".into(), f.store.group_url("a").unwrap(), next).is_err());
        assert_eq!(original.hwid, f.store.groups()[0].hwid);
        assert_eq!(fs::read(f.dir.join("state.json")).unwrap(), before);
    }
}

#[cfg(test)] mod settings_tests {
    use super::*;
    #[test] fn settings_atomic_persistence_auto_and_cache_compatibility() {
        let dir=std::env::temp_dir().join(format!("dot-settings-{}-{}",std::process::id(),crate::diagnostics::now_ms()));
        let path=dir.join("state.json");
        let store=Store::open(path.clone()).unwrap();
        let n=crate::hysteria2::parse_hysteria2("hy2://secret@example.com#HY2").unwrap();
        store.upsert_group(SubscriptionGroup{id:"g".into(),name:"test".into(),url:String::new(),updated_at_ms:1,nodes:vec![n.clone()],hwid:None}).unwrap();
        assert!(store.auto_selection("g").is_err());
        let s=store.preferences().advanced.ping;
        let r=crate::diagnostics::measure(&s,false,&std::sync::atomic::AtomicBool::new(false),||Ok(35));
        store.record_diagnostic(&n.id,r).unwrap(); assert!(store.auto_selection("g").is_ok());
        let reopened=Store::open(path.clone()).unwrap(); assert_eq!(reopened.groups()[0].nodes[0].latency_ms,Some(35));
        let mut settings=reopened.preferences().advanced; settings.ping.method=crate::settings::PingMethod::Tcp;
        reopened.set_advanced(settings.clone()).unwrap(); assert!(reopened.groups()[0].nodes[0].latency_ms.is_none()); assert!(reopened.auto_selection("g").is_err());
        fs::create_dir(path.with_extension("json.tmp")).unwrap(); settings.dns="8.8.8.8".into(); assert!(reopened.set_advanced(settings).is_err()); assert_eq!(reopened.preferences().advanced.dns,"1.1.1.1");
        let _=fs::remove_dir_all(dir);
    }
}
