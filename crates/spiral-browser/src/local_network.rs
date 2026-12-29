//! Local Network Access (M3-34 slice 4, ADR 0039): which documents
//! may open connections to more private networks than their own.
//!
//! Addresses fall into three spaces, from least to most private:
//! public, local (private and link-local) and loopback. A document
//! may always connect to its own space or a less private one. For a
//! more private one its origin needs the matching permission:
//! `local-network` or `loopback-network`, the split Chrome ships.
//!
//! Everything is decided on browser data, because the renderer may
//! be compromised:
//!
//! - **Who asks** is the site the browser spawned the renderer for,
//!   never a URL the renderer reports ([`Initiator`]).
//! - **From where** is the least private address the browser ever
//!   dialled for that renderer's navigations. It only moves towards
//!   public, so a rebinding host cannot promote itself.
//! - A renderer whose navigations also reached another endpoint (a
//!   cross-origin redirect) may hold another site's document, so it
//!   can neither use nor request a permission.
//! - Only `https` sites can hold one; anyone on the path could
//!   inject content into an `http` page and use its grant.
//!
//! Answers are saved in a browser-only file outside the directory
//! renderers can write.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use log::{info, warn};
use spiral_core::TabId;
use spiral_net::egress_policy::{classify_address, AddressClass};

/// First line of the saved-permissions file.
const FILE_HEADER: &str = "spiral-local-network 1";

/// Questions that may wait for the user at once; further ones are
/// refused rather than queued.
const MAX_PENDING: usize = 16;

/// How private an address is. Ordered: later is more private.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum AddressSpace {
    Public,
    Local,
    Loopback,
}

impl AddressSpace {
    /// The space of a connection target, or `None` for addresses a
    /// document may never reach (multicast, unspecified — which
    /// some systems route to the local machine — documentation).
    fn of_target(ip: IpAddr) -> Option<Self> {
        match classify_address(ip) {
            AddressClass::Public => Some(Self::Public),
            AddressClass::Private | AddressClass::LinkLocal => Some(Self::Local),
            AddressClass::Loopback => Some(Self::Loopback),
            AddressClass::Multicast
            | AddressClass::Unspecified
            | AddressClass::Documentation
            | AddressClass::Reserved => None,
        }
    }
}

/// A Local Network Access permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NetworkPermission {
    /// Connect to devices on the local network.
    LocalNetwork,
    /// Connect to programs on this computer.
    LoopbackNetwork,
}

impl NetworkPermission {
    const ALL: [Self; 2] = [Self::LocalNetwork, Self::LoopbackNetwork];

    fn space(self) -> AddressSpace {
        match self {
            Self::LocalNetwork => AddressSpace::Local,
            Self::LoopbackNetwork => AddressSpace::Loopback,
        }
    }

    /// What granting it allows, for the prompt.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::LocalNetwork => "connect to devices on your local network",
            Self::LoopbackNetwork => "connect to programs on this computer",
        }
    }
}

impl fmt::Display for NetworkPermission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::LocalNetwork => "local-network",
            Self::LoopbackNetwork => "loopback-network",
        })
    }
}

/// The user's answer to a [`PermissionPrompt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAnswer {
    /// Allow, and remember it.
    Allow,
    /// Block, and remember it.
    Block,
    /// Not now: refused until the browser restarts, never saved.
    Dismiss,
}

/// A question waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPrompt {
    /// The asking origin (`https://host:port`).
    pub origin: String,
    /// What it asks for.
    pub permission: NetworkPermission,
    /// The tab whose document asked.
    pub tab_id: TabId,
}

/// The outcome of [`LocalNetworkAccess::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Dial.
    Allowed,
    /// Refused, with the reason.
    Denied(String),
    /// The user has been asked and has not answered.
    Pending,
}

/// One saved permission answer, as the shell lists it (M3-36).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPermission {
    /// The origin the answer applies to (`https://host:port`).
    pub origin: String,
    /// What the answer covers.
    pub permission: NetworkPermission,
    /// `true` allows, `false` blocks.
    pub allowed: bool,
}

/// What the browser knows about the documents in one renderer.
#[derive(Debug, Clone)]
pub struct Initiator {
    /// `scheme://host:port`, assigned by the browser at spawn.
    site: String,
    state: Arc<Mutex<InitiatorState>>,
}

#[derive(Debug, Default)]
struct InitiatorState {
    /// Least private space dialled for a navigation, once any was.
    space: Option<AddressSpace>,
    /// A navigation reached an endpoint other than the site's own.
    foreign: bool,
}

impl Initiator {
    /// The renderer the browser spawned for `site` (a
    /// [`crate::site_key`]).
    #[must_use]
    pub fn new(site: &str) -> Self {
        Self {
            site: site.to_string(),
            state: Arc::default(),
        }
    }

    /// The browser connected one of this renderer's navigations to
    /// `host:port` at `ip`. Call before handing the socket over.
    pub fn record_navigation(&self, host: &str, port: u16, ip: IpAddr) {
        // An address of no usable space counts as public: the
        // least privileged starting point.
        let space = AddressSpace::of_target(ip).unwrap_or(AddressSpace::Public);
        let mut state = lock(&self.state);
        state.space = Some(state.space.map_or(space, |known| known.min(space)));
        state.foreign |= !self.is_own_endpoint(host, port);
    }

    fn is_own_endpoint(&self, host: &str, port: u16) -> bool {
        fn bare(host: &str) -> &str {
            host.trim_start_matches('[').trim_end_matches(']')
        }
        self.site
            .split_once("://")
            .and_then(|(_, authority)| authority.rsplit_once(':'))
            .is_some_and(|(own_host, own_port)| {
                own_port.parse() == Ok(port) && bare(own_host).eq_ignore_ascii_case(bare(host))
            })
    }
}

/// Runs when the waiting questions change.
type Notify = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Inner {
    /// Remembered answers: `true` allows.
    saved: BTreeMap<(String, NetworkPermission), bool>,
    /// Dismissed questions, for this run only.
    dismissed: HashSet<(String, NetworkPermission)>,
    pending: Vec<PermissionPrompt>,
    /// Where answers persist; `None` keeps them in memory.
    path: Option<PathBuf>,
    /// Whether anyone can answer a question.
    interactive: bool,
    notify: Option<Notify>,
}

/// The profile's Local Network Access permissions and the questions
/// waiting for the user. Clones share one state: the shell answers,
/// every renderer's broker asks. The default has no user to ask, so
/// it refuses whatever needs a permission.
#[derive(Clone, Default)]
pub struct LocalNetworkAccess(Arc<Mutex<Inner>>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Poisoning only means another thread panicked while holding
    // it; every update leaves the state consistent.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LocalNetworkAccess {
    /// Permissions for a shell that shows prompts, remembered in
    /// `path` (`None`: for this run only). An unreadable or
    /// malformed file is ignored whole, so the user is asked again.
    #[must_use]
    pub fn interactive(path: Option<PathBuf>) -> Self {
        let saved = path
            .as_ref()
            .and_then(|path| match std::fs::read_to_string(path) {
                Ok(text) => decode(&text).or_else(|| {
                    warn!("ignoring malformed permissions file {}", path.display());
                    None
                }),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    warn!("permissions file {} unreadable: {err}", path.display());
                    None
                }
            })
            .unwrap_or_default();
        Self(Arc::new(Mutex::new(Inner {
            saved,
            path,
            interactive: true,
            ..Inner::default()
        })))
    }

    /// Call `notify` whenever the waiting questions change (the
    /// shell wakes its event loop). It must not call back in here.
    pub fn set_notify(&self, notify: impl Fn() + Send + 'static) {
        lock(&self.0).notify = Some(Box::new(notify));
    }

    /// May `initiator`'s document in `tab_id` connect to a host that
    /// resolved to `addresses`? Every address counts, so a mixed
    /// answer needs the permission for its most private member too.
    #[must_use]
    pub fn check(&self, initiator: &Initiator, tab_id: TabId, addresses: &[IpAddr]) -> Access {
        let (own, foreign) = {
            let state = lock(&initiator.state);
            (state.space, state.foreign)
        };
        let Some(own) = own else {
            return Access::Denied("no document has loaded in this renderer".to_string());
        };
        let mut targets = Vec::with_capacity(addresses.len());
        for ip in addresses {
            match AddressSpace::of_target(*ip) {
                Some(space) => targets.push(space),
                None => return Access::Denied(format!("{ip} is not reachable from a page")),
            }
        }
        for permission in NetworkPermission::ALL {
            let space = permission.space();
            if space <= own || !targets.contains(&space) {
                continue;
            }
            if foreign {
                return Access::Denied(format!(
                    "{permission} is unavailable after a cross-origin redirect"
                ));
            }
            if !initiator.site.starts_with("https://") {
                return Access::Denied(format!("{permission} needs an https page"));
            }
            match self.ask(&initiator.site, permission, tab_id) {
                Access::Allowed => {}
                refused => return refused,
            }
        }
        Access::Allowed
    }

    fn ask(&self, origin: &str, permission: NetworkPermission, tab_id: TabId) -> Access {
        let mut inner = lock(&self.0);
        let key = (origin.to_string(), permission);
        match inner.saved.get(&key) {
            Some(true) => return Access::Allowed,
            Some(false) => return Access::Denied(format!("{permission} is blocked for {origin}")),
            None => {}
        }
        if !inner.interactive || inner.dismissed.contains(&key) {
            return Access::Denied(format!("{permission} is not granted to {origin}"));
        }
        if inner
            .pending
            .iter()
            .any(|p| p.origin == origin && p.permission == permission)
        {
            return Access::Pending;
        }
        if inner.pending.len() >= MAX_PENDING {
            return Access::Denied("too many permission questions are waiting".to_string());
        }
        info!("asking the user: {permission} for {origin} (tab {tab_id})");
        inner.pending.push(PermissionPrompt {
            origin: origin.to_string(),
            permission,
            tab_id,
        });
        inner.changed();
        Access::Pending
    }

    /// The question to show, oldest first.
    #[must_use]
    pub fn current_prompt(&self) -> Option<PermissionPrompt> {
        lock(&self.0).pending.first().cloned()
    }

    /// Record the user's answer to `prompt`. Ignored if the question
    /// was withdrawn meanwhile.
    pub fn answer(&self, prompt: &PermissionPrompt, answer: PromptAnswer) {
        let mut inner = lock(&self.0);
        let Some(at) = inner.pending.iter().position(|p| p == prompt) else {
            return;
        };
        inner.pending.remove(at);
        let key = (prompt.origin.clone(), prompt.permission);
        info!("{} for {}: {answer:?}", prompt.permission, prompt.origin);
        match answer {
            PromptAnswer::Dismiss => {
                inner.dismissed.insert(key);
            }
            PromptAnswer::Allow | PromptAnswer::Block => {
                inner.saved.insert(key, answer == PromptAnswer::Allow);
                if let Err(err) = inner.persist() {
                    warn!("permission kept for this run only; saving failed: {err}");
                }
            }
        }
        inner.changed();
    }

    /// `tab_id` navigated away or closed: drop its questions.
    pub fn withdraw(&self, tab_id: TabId) {
        let mut inner = lock(&self.0);
        let before = inner.pending.len();
        inner.pending.retain(|p| p.tab_id != tab_id);
        if inner.pending.len() != before {
            inner.changed();
        }
    }

    /// The saved answers, ordered by origin then permission (M3-36).
    #[must_use]
    pub fn saved_permissions(&self) -> Vec<SavedPermission> {
        lock(&self.0)
            .saved
            .iter()
            .map(|((origin, permission), allowed)| SavedPermission {
                origin: origin.clone(),
                permission: *permission,
                allowed: *allowed,
            })
            .collect()
    }

    /// Change one saved answer from the shell (M3-36): `Some(allowed)`
    /// saves it, `None` resets the pair to unanswered so the next
    /// connect asks again (a this-run dismissal of the same pair is
    /// cleared too). The change persists like a prompt answer and
    /// applies to the next connect. Returns whether anything changed;
    /// an origin the saved file could not hold is refused.
    pub fn set_saved_permission(
        &self,
        origin: &str,
        permission: NetworkPermission,
        answer: Option<bool>,
    ) -> bool {
        // The saved file holds only well-formed https origins (see
        // `decode`), so refuse one it could not round-trip.
        if !origin.starts_with("https://") || origin.contains(' ') {
            return false;
        }
        let mut inner = lock(&self.0);
        let key = (origin.to_string(), permission);
        let changed = match answer {
            Some(allowed) => inner.saved.insert(key.clone(), allowed) != Some(allowed),
            None => {
                let removed = inner.saved.remove(&key).is_some();
                let undismissed = inner.dismissed.remove(&key);
                removed || undismissed
            }
        };
        if !changed {
            return false;
        }
        info!("saved permission {permission} for {origin} set to {answer:?}");
        if let Err(err) = inner.persist() {
            warn!("permission kept for this run only; saving failed: {err}");
        }
        inner.changed();
        true
    }
}

impl Inner {
    fn changed(&self) {
        if let Some(notify) = &self.notify {
            notify();
        }
    }

    /// Replace the saved file atomically.
    fn persist(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, encode(&self.saved))?;
        std::fs::rename(&tmp, path)
    }
}

fn encode(saved: &BTreeMap<(String, NetworkPermission), bool>) -> String {
    let mut text = format!("{FILE_HEADER}\n");
    for ((origin, permission), allowed) in saved {
        let verdict = if *allowed { "allow" } else { "block" };
        text.push_str(&format!("{verdict} {permission} {origin}\n"));
    }
    text
}

/// `None` unless every line is well formed.
fn decode(text: &str) -> Option<BTreeMap<(String, NetworkPermission), bool>> {
    let mut lines = text.lines();
    if lines.next()? != FILE_HEADER {
        return None;
    }
    let mut saved = BTreeMap::new();
    for line in lines {
        let mut fields = line.split(' ');
        let allowed = match fields.next()? {
            "allow" => true,
            "block" => false,
            _ => return None,
        };
        let name = fields.next()?;
        let permission = NetworkPermission::ALL
            .into_iter()
            .find(|p| p.to_string() == name)?;
        let origin = fields.next()?;
        if !origin.starts_with("https://") || fields.next().is_some() {
            return None;
        }
        if saved
            .insert((origin.to_string(), permission), allowed)
            .is_some()
        {
            return None;
        }
    }
    Some(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: TabId = TabId(1);
    const SITE: &str = "https://app.example:443";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn document(site: &str, host: &str, port: u16, at: &str) -> Initiator {
        let initiator = Initiator::new(site);
        initiator.record_navigation(host, port, ip(at));
        initiator
    }

    fn public_page() -> Initiator {
        document(SITE, "app.example", 443, "93.184.216.34")
    }

    fn denied(access: &Access, why: &str) {
        assert!(
            matches!(access, Access::Denied(reason) if reason.contains(why)),
            "{access:?} should mention {why:?}"
        );
    }

    #[test]
    fn only_more_private_spaces_need_permission() {
        let lna = LocalNetworkAccess::default();
        let local = document("http://10.0.0.2:80", "10.0.0.2", 80, "10.0.0.2");
        let loopback = document("http://[::1]:80", "::1", 80, "::1");
        for (page, target, allowed) in [
            (&public_page(), "8.8.8.8", true),
            (&public_page(), "192.168.1.1", false),
            (&public_page(), "169.254.169.254", false),
            (&public_page(), "::ffff:127.0.0.1", false),
            (&local, "8.8.8.8", true),
            (&local, "192.168.1.1", true),
            (&local, "127.0.0.1", false),
            (&loopback, "127.0.0.1", true),
            (&loopback, "192.168.1.1", true),
            (&loopback, "0.0.0.0", false),
        ] {
            let access = lna.check(page, TAB, &[ip(target)]);
            assert_eq!(access == Access::Allowed, allowed, "{page:?} -> {target}");
        }
        denied(
            &lna.check(&Initiator::new(SITE), TAB, &[ip("8.8.8.8")]),
            "no document",
        );
    }

    #[test]
    fn a_grant_covers_one_origin_and_one_permission() {
        let lna = LocalNetworkAccess::interactive(None);
        let page = public_page();
        let router = [ip("192.168.1.1")];
        assert_eq!(lna.check(&page, TAB, &router), Access::Pending);
        // Asking again does not add a second question.
        assert_eq!(lna.check(&page, TAB, &router), Access::Pending);
        let prompt = lna.current_prompt().unwrap();
        assert_eq!(prompt.origin, SITE);
        assert_eq!(prompt.permission, NetworkPermission::LocalNetwork);
        lna.answer(&prompt, PromptAnswer::Allow);
        assert_eq!(lna.current_prompt(), None);
        assert_eq!(lna.check(&page, TAB, &router), Access::Allowed);
        // A mixed answer still needs the loopback permission.
        let mixed = [ip("192.168.1.1"), ip("127.0.0.1")];
        assert_eq!(lna.check(&page, TAB, &mixed), Access::Pending);
        assert_eq!(
            lna.current_prompt().unwrap().permission,
            NetworkPermission::LoopbackNetwork
        );
        let other = document("https://b.example:443", "b.example", 443, "8.8.8.8");
        assert_eq!(lna.check(&other, TAB, &router), Access::Pending);
    }

    #[test]
    fn block_dismiss_and_withdraw() {
        let lna = LocalNetworkAccess::interactive(None);
        let page = public_page();
        let target = [ip("127.0.0.1")];
        assert_eq!(lna.check(&page, TAB, &target), Access::Pending);
        let prompt = lna.current_prompt().unwrap();
        lna.withdraw(TAB);
        assert_eq!(lna.current_prompt(), None);
        // A late answer to a withdrawn question grants nothing.
        lna.answer(&prompt, PromptAnswer::Allow);
        assert_eq!(lna.check(&page, TAB, &target), Access::Pending);
        lna.answer(&prompt, PromptAnswer::Dismiss);
        denied(&lna.check(&page, TAB, &target), "not granted");

        let router = [ip("10.0.0.1")];
        assert_eq!(lna.check(&page, TAB, &router), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Block);
        denied(&lna.check(&page, TAB, &router), "blocked");
    }

    #[test]
    fn redirected_insecure_and_rebound_documents_cannot_use_a_grant() {
        let lna = LocalNetworkAccess::interactive(None);
        let target = [ip("127.0.0.1")];
        let page = public_page();
        assert_eq!(lna.check(&page, TAB, &target), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Allow);
        assert_eq!(lna.check(&page, TAB, &target), Access::Allowed);

        page.record_navigation("evil.example", 443, ip("8.8.8.8"));
        denied(&lna.check(&page, TAB, &target), "cross-origin");
        let insecure = document("http://app.example:80", "app.example", 80, "8.8.8.8");
        denied(&lna.check(&insecure, TAB, &target), "https");
        // Rebinding to loopback later does not make a page local.
        insecure.record_navigation("app.example", 80, ip("127.0.0.1"));
        denied(&lna.check(&insecure, TAB, &target), "https");
        // With nobody to ask, the answer is no.
        denied(
            &LocalNetworkAccess::default().check(&public_page(), TAB, &target),
            "not granted",
        );
    }

    #[test]
    fn answers_persist_but_dismissals_do_not() {
        let dir = std::env::temp_dir().join(format!("spiral-lna-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("local-network.txt");
        let page = public_page();
        let lna = LocalNetworkAccess::interactive(Some(path.clone()));
        assert_eq!(lna.check(&page, TAB, &[ip("10.0.0.1")]), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Allow);
        assert_eq!(lna.check(&page, TAB, &[ip("::1")]), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Dismiss);

        let reloaded = LocalNetworkAccess::interactive(Some(path.clone()));
        assert_eq!(
            reloaded.check(&page, TAB, &[ip("10.0.0.1")]),
            Access::Allowed
        );
        assert_eq!(reloaded.check(&page, TAB, &[ip("::1")]), Access::Pending);

        // One bad line discards the file: ask again, never guess.
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("allow everything https://evil.example:443\n");
        std::fs::write(&path, text).unwrap();
        let damaged = LocalNetworkAccess::interactive(Some(path));
        assert_eq!(
            damaged.check(&page, TAB, &[ip("10.0.0.1")]),
            Access::Pending
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saved_permissions_list_flip_and_reset() {
        let dir = std::env::temp_dir().join(format!("spiral-lna-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("local-network.txt");
        let lna = LocalNetworkAccess::interactive(Some(path.clone()));
        let page = public_page();
        assert_eq!(lna.check(&page, TAB, &[ip("10.0.0.1")]), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Allow);
        assert_eq!(lna.check(&page, TAB, &[ip("::1")]), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Block);

        let listed = lna.saved_permissions();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|p| {
            p.origin == SITE && p.permission == NetworkPermission::LocalNetwork && p.allowed
        }));
        assert!(listed.iter().any(|p| {
            p.origin == SITE && p.permission == NetworkPermission::LoopbackNetwork && !p.allowed
        }));

        // Flip the block to an allow: the next connect dials.
        assert!(lna.set_saved_permission(SITE, NetworkPermission::LoopbackNetwork, Some(true)));
        assert_eq!(lna.check(&page, TAB, &[ip("::1")]), Access::Allowed);
        // Reset the allow: the next connect asks again.
        assert!(lna.set_saved_permission(SITE, NetworkPermission::LocalNetwork, None));
        assert_eq!(lna.check(&page, TAB, &[ip("10.0.0.1")]), Access::Pending);
        // Resetting an untouched pair changes nothing, and an origin
        // the file could not hold is refused.
        assert!(!lna.set_saved_permission(SITE, NetworkPermission::LocalNetwork, None));
        assert!(!lna.set_saved_permission(
            "http://app.example:80",
            NetworkPermission::LocalNetwork,
            Some(true)
        ));

        // Flip and reset both persisted.
        let reloaded = LocalNetworkAccess::interactive(Some(path));
        let listed = reloaded.saved_permissions();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].allowed);
        assert_eq!(listed[0].permission, NetworkPermission::LoopbackNetwork);
        assert_eq!(reloaded.check(&page, TAB, &[ip("::1")]), Access::Allowed);
        assert_eq!(
            reloaded.check(&page, TAB, &[ip("10.0.0.1")]),
            Access::Pending
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reset_clears_a_this_run_dismissal() {
        let lna = LocalNetworkAccess::interactive(None);
        let page = public_page();
        let target = [ip("127.0.0.1")];
        assert_eq!(lna.check(&page, TAB, &target), Access::Pending);
        lna.answer(&lna.current_prompt().unwrap(), PromptAnswer::Dismiss);
        denied(&lna.check(&page, TAB, &target), "not granted");
        // Nothing was saved, but the reset still clears the
        // dismissal, so the next connect asks again.
        assert!(lna.set_saved_permission(SITE, NetworkPermission::LoopbackNetwork, None));
        assert_eq!(lna.check(&page, TAB, &target), Access::Pending);
        assert!(!lna.set_saved_permission(SITE, NetworkPermission::LocalNetwork, None));
    }
}
