//! Forges: the hosts a repository's remotes live on, as a seam.
//!
//! A forge is what a remote *is* beyond a URL: whether it recognises the
//! URL at all, what a pull/merge request link to it looks like, what such
//! a request is called there, and where its head can be fetched from —
//! `Some(refspec)` on the hosts that publish one (`refs/pull/N/head` on
//! GitHub), `None` on the hosts that publish none (Bitbucket Cloud), so a
//! client can say so on the row instead of failing after the click.
//!
//! Pure string work over URLs a listing already read: no I/O, no deps.
//! Acquisition of the ref a forge names is `gitten-git`'s
//! `fetch_refspec`; which remote a filter means is
//! [`Forges::pull_request`] here, so every client matches `#123` and a
//! pasted link the same way.

use std::sync::Arc;

use crate::refs::Remote;

/// One forge's answer to "what is this host": the paragraph a client
/// needs before it can offer a pull request row at all.
pub trait Forge: Send + Sync {
    /// The forge's name as a reader says it: `GitHub`, `GitLab`.
    fn name(&self) -> &'static str;
    /// Whether `url` is a remote of this forge — ssh
    /// (`git@host:owner/repo.git`) and https forms alike.
    fn recognizes(&self, url: &str) -> bool;
    /// The `owner/repo` a remote URL names, when this forge recognises
    /// it: everything before the repository's own name is the owner
    /// (subgroups included), and a `.git` suffix is not part of the name.
    fn repo_of(&self, url: &str) -> Option<(String, String)> {
        if self.recognizes(url) {
            owner_repo(&split_url(url)?.1)
        } else {
            None
        }
    }
    /// Parses a pull/merge request link of this forge's spelling into
    /// its repository and number. `None` off this forge's hosts and off
    /// its link shapes alike.
    fn parse_link(&self, link: &str) -> Option<Ref>;
    /// What such a request is called here: `pull request`, `merge request`.
    fn noun(&self) -> &'static str;
    /// The refspec source the request's head can be fetched from, or
    /// `None` when the host publishes no such ref.
    fn head_ref(&self, number: u32) -> Option<String>;
    /// The page that opens a request from `head` into `base`, for a remote
    /// at `url`. `None` when the forge has no such address.
    fn new_request(&self, _url: &str, _base: &str, _head: &str) -> Option<String> {
        None
    }
    /// Why a row for this forge is disabled: the host publishes no head
    /// ref, so opening one here would fetch nothing. Spelled from the
    /// forge's own name and noun, so a new forge's sentence is its own.
    fn no_head_reason(&self) -> String {
        format!(
            "{} publishes no {} refs — open its branch",
            self.name(),
            self.noun()
        )
    }
}

/// A pull/merge request, parsed: whose repository, which number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub owner: String,
    pub repo: String,
    pub number: u32,
}

impl Ref {
    /// `owner/repo`, the slug two spellings of one repository share.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// The pull request a picker filter names, resolved against a
/// repository's remotes: the remote to fetch from, the local branch the
/// head lands in, and whether the forge can be fetched from at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// The remote's local name, e.g. `origin` — what a fetch addresses.
    pub remote: String,
    pub owner: String,
    pub repo: String,
    pub number: u32,
    /// The forge's own noun for the thing.
    pub noun: &'static str,
    /// The forge's name.
    pub forge: &'static str,
    /// Where the head can be fetched from; `None` disables the row.
    pub head_ref: Option<String>,
    /// Set exactly when `head_ref` is `None`: why the row is disabled.
    pub disabled_reason: Option<String>,
}

impl PullRequest {
    /// The local branch the fetched head lives in: `pr/123`. A re-open
    /// force-updates it, so the branch always names the request's
    /// current head rather than the one first fetched.
    pub fn local_branch(&self) -> String {
        format!("pr/{}", self.number)
    }
}

/// Every forge this client knows, in registration order. A later
/// registration under a name replaces the earlier one, as everywhere on
/// `Host`: a built-in can be corrected, a new one added beside them.
#[derive(Clone, Default)]
pub struct Forges {
    forges: Vec<Arc<dyn Forge>>,
}

impl Forges {
    /// The shipped three: GitHub and GitLab, which publish their heads,
    /// and Bitbucket, which parses links but publishes none.
    pub fn builtin() -> Self {
        let mut forges = Forges::default();
        forges.register(GitHub);
        forges.register(GitLab);
        forges.register(Bitbucket);
        forges
    }

    /// Adds a forge, replacing a same-named one: registering is how an
    /// extension brings its host, and correcting is the same call.
    pub fn register(&mut self, forge: impl Forge + 'static) {
        let forge: Arc<dyn Forge> = Arc::new(forge);
        if let Some(slot) = self.forges.iter_mut().find(|f| f.name() == forge.name()) {
            *slot = forge;
        } else {
            self.forges.push(forge);
        }
    }

    /// The registered names, in order.
    pub fn names(&self) -> Vec<&'static str> {
        self.forges.iter().map(|f| f.name()).collect()
    }

    /// The forge recognising a remote URL, if any does.
    pub fn forge_for_url(&self, url: &str) -> Option<&dyn Forge> {
        self.forges
            .iter()
            .find(|f| f.recognizes(url))
            .map(|f| f.as_ref())
    }

    /// Parses a link with whichever forge recognises its spelling.
    pub fn parse_link(&self, link: &str) -> Option<(&dyn Forge, Ref)> {
        for forge in &self.forges {
            if let Some(found) = forge.parse_link(link) {
                return Some((forge.as_ref(), found));
            }
        }
        None
    }

    /// Resolves a picker filter to the pull request it names, against
    /// the repository's remotes:
    ///
    /// - a pasted link matches the remote whose URL is the same
    ///   owner/repo on the same forge — a link to somebody else's
    ///   repository names nothing here;
    /// - `#123` matches the first remote whose forge is recognised,
    ///   `origin` preferred over every other.
    pub fn pull_request(&self, filter: &str, remotes: &[Remote]) -> Option<PullRequest> {
        let filter = filter.trim();
        if filter.is_empty() {
            return None;
        }
        if let Some((forge, link)) = self.parse_link(filter) {
            for remote in preferred(remotes) {
                for url in &remote.urls {
                    if forge.name() == self.forge_for_url(url).map(|f| f.name()).unwrap_or("")
                        && forge
                            .repo_of(url)
                            .is_some_and(|(o, r)| same_slug(&o, &r, &link))
                    {
                        return Some(self.make(
                            forge,
                            remote,
                            &link.owner.clone(),
                            &link.repo.clone(),
                            link.number,
                        ));
                    }
                }
            }
            return None;
        }
        let number = parse_number(filter)?;
        for remote in preferred(remotes) {
            for url in &remote.urls {
                if let Some(forge) = self.forge_for_url(url) {
                    let (owner, repo) = forge.repo_of(url)?;
                    return Some(self.make(forge, remote, &owner, &repo, number));
                }
            }
        }
        None
    }

    fn make(
        &self,
        forge: &dyn Forge,
        remote: &Remote,
        owner: &str,
        repo: &str,
        number: u32,
    ) -> PullRequest {
        let head_ref = forge.head_ref(number);
        let disabled_reason = head_ref.is_none().then(|| forge.no_head_reason());
        PullRequest {
            remote: remote.name.to_string_lossy().into_owned(),
            owner: owner.to_string(),
            repo: repo.to_string(),
            number,
            noun: forge.noun(),
            forge: forge.name(),
            head_ref,
            disabled_reason,
        }
    }
}

/// `origin` first, the rest in listing order — stable, so a repository
/// with no origin keeps the order its remotes were read in.
fn preferred(remotes: &[Remote]) -> Vec<&Remote> {
    let mut out: Vec<&Remote> = remotes
        .iter()
        .filter(|r| r.name.as_bytes() == b"origin")
        .collect();
    out.extend(remotes.iter().filter(|r| r.name.as_bytes() != b"origin"));
    out
}

fn same_slug(owner: &str, repo: &str, link: &Ref) -> bool {
    owner.eq_ignore_ascii_case(&link.owner) && repo.eq_ignore_ascii_case(&link.repo)
}

/// `#123` and nothing else: a bare number is a branch filter first.
fn parse_number(filter: &str) -> Option<u32> {
    let digits = filter.strip_prefix('#')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<u32>() {
        Ok(n) if n > 0 => Some(n),
        _ => None,
    }
}

// ------------------------------------------------------------ URL spelling

/// A remote or link URL as `(host, path segments)`: the host lowercased,
/// the path split with empties dropped and a trailing `.git` taken off
/// the last segment. Handles `ssh://`/`https://` URLs (userinfo and
/// ports fall away), the scp-like `git@host:owner/repo` spelling, and a
/// bare `host/owner/repo` link. Anything else is not a URL here.
pub fn split_url(url: &str) -> Option<(String, Vec<String>)> {
    let url = url.trim().split(['#', '?']).next().unwrap_or("");
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if scheme.is_empty() {
            return None;
        }
        match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        }
    } else if let Some((before, after)) = url.split_once(':') {
        // Scp-like: the colon precedes any slash, and what precedes it
        // at most carries a user.
        if before.contains('/') {
            return None;
        }
        (before, after)
    } else {
        match url.split_once('/') {
            Some((authority, path)) if authority.contains('.') => (authority, path),
            _ => return None,
        }
    };
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_lowercase();
    if host.is_empty() {
        return None;
    }
    let mut segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(last) = segments.last_mut() {
        if let Some(stripped) = last.strip_suffix(".git") {
            *last = stripped.to_string();
        }
    }
    Some((host, segments))
}

/// The owner (every segment but the last, subgroups and all) and the
/// repository (the last) of a path's tail.
pub fn owner_repo(segments: &[String]) -> Option<(String, String)> {
    if segments.len() < 2 {
        return None;
    }
    let (owner, repo) = segments.split_at(segments.len() - 1);
    Some((owner.join("/"), repo[0].clone()))
}

pub fn segment_number(segments: &[String], at: usize) -> Option<u32> {
    segments.get(at)?.parse::<u32>().ok().filter(|n| *n > 0)
}

/// A forge recognised by the hosts it serves: the shared half of the
/// three built-ins, spelled once. The rest — link shape, noun, head ref
/// — is what differs, and what an extension's forge answers for itself.
struct Hosts(&'static [&'static str]);

impl Hosts {
    fn serves(&self, url: &str) -> bool {
        split_url(url).is_some_and(|(host, _)| self.0.contains(&host.as_str()))
    }

    fn segments_of(&self, url: &str) -> Option<Vec<String>> {
        let (host, segments) = split_url(url)?;
        self.0.contains(&host.as_str()).then_some(segments)
    }
}

/// A branch name inside an address: a `/` stays, and what an address gives a
/// meaning of its own is written as its bytes.
fn escape(name: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// GitHub: `github.com/owner/repo/pull/N`, head at `refs/pull/N/head`.
pub struct GitHub;

impl Forge for GitHub {
    fn name(&self) -> &'static str {
        "GitHub"
    }

    fn recognizes(&self, url: &str) -> bool {
        Hosts(&["github.com"]).serves(url)
    }

    fn parse_link(&self, link: &str) -> Option<Ref> {
        let segments = Hosts(&["github.com"]).segments_of(link)?;
        if segments.len() >= 4 && (segments[2] == "pull" || segments[2] == "pulls") {
            let (owner, repo) = owner_repo(&segments[..2])?;
            return Some(Ref {
                owner,
                repo,
                number: segment_number(&segments, 3)?,
            });
        }
        None
    }

    fn noun(&self) -> &'static str {
        "pull request"
    }

    fn head_ref(&self, number: u32) -> Option<String> {
        Some(format!("refs/pull/{number}/head"))
    }

    fn new_request(&self, url: &str, base: &str, head: &str) -> Option<String> {
        let (owner, repo) = self.repo_of(url)?;
        let (base, head) = (escape(base), escape(head));
        Some(format!(
            "https://github.com/{owner}/{repo}/compare/{base}...{head}?expand=1"
        ))
    }
}

/// GitLab: `gitlab.com/owner/repo/-/merge_requests/N`, head at
/// `refs/merge-requests/N/head`. Self-hosted instances serve their own
/// hosts, which this built-in leaves to an extension's forge.
pub struct GitLab;

impl Forge for GitLab {
    fn name(&self) -> &'static str {
        "GitLab"
    }

    fn recognizes(&self, url: &str) -> bool {
        Hosts(&["gitlab.com"]).serves(url)
    }

    fn parse_link(&self, link: &str) -> Option<Ref> {
        let segments = Hosts(&["gitlab.com"]).segments_of(link)?;
        let at = segments.iter().position(|s| s == "merge_requests")?;
        let mut prefix: &[String] = &segments[..at];
        if prefix.last().is_some_and(|s| s == "-") {
            prefix = &prefix[..prefix.len() - 1];
        }
        let (owner, repo) = owner_repo(prefix)?;
        Some(Ref {
            owner,
            repo,
            number: segment_number(&segments, at + 1)?,
        })
    }

    fn noun(&self) -> &'static str {
        "merge request"
    }

    fn head_ref(&self, number: u32) -> Option<String> {
        Some(format!("refs/merge-requests/{number}/head"))
    }

    fn new_request(&self, url: &str, base: &str, head: &str) -> Option<String> {
        let (owner, repo) = self.repo_of(url)?;
        let (base, head) = (escape(base), escape(head));
        Some(format!(
            "https://gitlab.com/{owner}/{repo}/-/merge_requests/new\
             ?merge_request[source_branch]={head}&merge_request[target_branch]={base}"
        ))
    }
}

/// Bitbucket: `bitbucket.org/workspace/repo/pull-requests/N` parses,
/// but Bitbucket Cloud publishes no head ref to fetch — a row for it is
/// disabled with that reason, never attempted and failed.
pub struct Bitbucket;

impl Forge for Bitbucket {
    fn name(&self) -> &'static str {
        "Bitbucket"
    }

    fn recognizes(&self, url: &str) -> bool {
        Hosts(&["bitbucket.org"]).serves(url)
    }

    fn parse_link(&self, link: &str) -> Option<Ref> {
        let segments = Hosts(&["bitbucket.org"]).segments_of(link)?;
        if segments.len() >= 4 && segments[2] == "pull-requests" {
            let (owner, repo) = owner_repo(&segments[..2])?;
            return Some(Ref {
                owner,
                repo,
                number: segment_number(&segments, 3)?,
            });
        }
        None
    }

    fn noun(&self) -> &'static str {
        "pull request"
    }

    fn head_ref(&self, _number: u32) -> Option<String> {
        None
    }

    fn new_request(&self, url: &str, base: &str, head: &str) -> Option<String> {
        let (owner, repo) = self.repo_of(url)?;
        let (base, head) = (escape(base), escape(head));
        Some(format!(
            "https://bitbucket.org/{owner}/{repo}/pull-requests/new?source={head}&dest={base}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::RefName;

    fn remote(name: &str, urls: &[&str]) -> Remote {
        Remote {
            name: RefName::from(name),
            urls: urls.iter().map(|u| u.to_string()).collect(),
        }
    }

    #[test]
    fn a_new_request_has_the_branches_in_its_address() {
        let at = |f: &dyn Forge, url| f.new_request(url, "main", "t3/a#b");
        assert_eq!(
            at(&GitHub, "git@github.com:alice/repo.git").unwrap(),
            "https://github.com/alice/repo/compare/main...t3/a%23b?expand=1"
        );
        assert_eq!(
            at(&Bitbucket, "https://bitbucket.org/team/repo").unwrap(),
            "https://bitbucket.org/team/repo/pull-requests/new?source=t3/a%23b&dest=main"
        );
        assert_eq!(at(&GitHub, "git@example.com:alice/repo.git"), None);
    }

    #[test]
    fn github_recognises_ssh_and_https_remotes_and_their_links() {
        let f = GitHub;
        for url in [
            "git@github.com:alice/repo.git",
            "git@github.com:alice/repo",
            "https://github.com/alice/repo.git",
            "https://github.com/alice/repo",
            "ssh://git@github.com/alice/repo.git",
            "https://alice@github.com/alice/repo.git",
        ] {
            assert!(f.recognizes(url), "{url}");
            assert_eq!(
                f.repo_of(url),
                Some(("alice".into(), "repo".into())),
                "{url}"
            );
        }
        assert!(!f.recognizes("git@gitlab.com:alice/repo.git"));
        assert!(!f.recognizes("/local/path/repo"));
        let link = f
            .parse_link("https://github.com/alice/repo/pull/42#discussion")
            .unwrap();
        assert_eq!(
            (link.owner.as_str(), link.repo.as_str(), link.number),
            ("alice", "repo", 42)
        );
        assert_eq!(link.slug(), "alice/repo");
        assert!(f
            .parse_link("https://github.com/alice/repo/issues/42")
            .is_none());
        assert!(f
            .parse_link("https://example.com/alice/repo/pull/42")
            .is_none());
        assert!(f
            .parse_link("https://github.com/alice/repo/pull/x")
            .is_none());
        assert_eq!(f.head_ref(42).as_deref(), Some("refs/pull/42/head"));
        assert_eq!(f.noun(), "pull request");
    }

    #[test]
    fn gitlab_and_bitbucket_parse_their_own_spellings() {
        let gl = GitLab;
        assert!(gl.recognizes("git@gitlab.com:group/sub/repo.git"));
        assert_eq!(
            gl.repo_of("https://gitlab.com/group/sub/repo"),
            Some(("group/sub".into(), "repo".into()))
        );
        let mr = gl
            .parse_link("https://gitlab.com/group/sub/repo/-/merge_requests/7")
            .unwrap();
        assert_eq!(
            (mr.owner.as_str(), mr.repo.as_str(), mr.number),
            ("group/sub", "repo", 7)
        );
        assert_eq!(
            gl.head_ref(7).as_deref(),
            Some("refs/merge-requests/7/head")
        );
        assert_eq!(gl.noun(), "merge request");

        let bb = Bitbucket;
        assert!(bb.recognizes("https://bitbucket.org/ws/repo.git"));
        let pr = bb
            .parse_link("https://bitbucket.org/ws/repo/pull-requests/3")
            .unwrap();
        assert_eq!((pr.owner.as_str(), pr.number), ("ws", 3));
        assert_eq!(
            bb.head_ref(3),
            None,
            "Bitbucket Cloud publishes no head ref"
        );
        assert_eq!(
            bb.no_head_reason(),
            "Bitbucket publishes no pull request refs — open its branch"
        );
    }

    #[test]
    fn a_number_prefers_origin_and_a_link_matches_its_own_repository() {
        let forges = Forges::builtin();
        let remotes = vec![
            remote("upstream", &["git@github.com:bob/two.git"]),
            remote("origin", &["https://github.com/alice/one.git"]),
        ];
        let pr = forges.pull_request("#12", &remotes).unwrap();
        assert_eq!(pr.remote, "origin", "origin wins over listing order");
        assert_eq!(
            (pr.owner.as_str(), pr.repo.as_str(), pr.number),
            ("alice", "one", 12)
        );
        assert_eq!(pr.local_branch(), "pr/12");
        assert_eq!(pr.head_ref.as_deref(), Some("refs/pull/12/head"));
        assert!(pr.disabled_reason.is_none());

        let linked = forges
            .pull_request("https://github.com/bob/two/pull/9", &remotes)
            .unwrap();
        assert_eq!(
            linked.remote, "upstream",
            "the link's repository picks its remote"
        );
        assert_eq!(linked.number, 9);

        assert!(
            forges
                .pull_request("https://github.com/carol/three/pull/1", &remotes)
                .is_none(),
            "a link to a repository no remote names matches nothing here"
        );
        assert!(
            forges.pull_request("12", &remotes).is_none(),
            "a bare number is a branch filter"
        );
        assert!(forges.pull_request("#x", &remotes).is_none());
        assert!(forges.pull_request("", &remotes).is_none());
        assert!(
            forges
                .pull_request("#1", &[remote("origin", &["git@local:x/y"])])
                .is_none(),
            "no recognised forge, no row"
        );
    }

    #[test]
    fn a_bitbucket_number_resolves_but_is_disabled_with_its_reason() {
        let forges = Forges::builtin();
        let remotes = vec![remote("origin", &["git@bitbucket.org:ws/repo.git"])];
        let pr = forges.pull_request("#5", &remotes).unwrap();
        assert_eq!(pr.forge, "Bitbucket");
        assert_eq!(pr.head_ref, None);
        assert_eq!(
            pr.disabled_reason.as_deref(),
            Some("Bitbucket publishes no pull request refs — open its branch")
        );
    }

    /// A forge no built-in knows: the swap test §14 owes. It registers
    /// beside the built-ins and answers for its own host's remotes and
    /// links, with the registry's matching doing the rest.
    struct Gitea;

    impl Forge for Gitea {
        fn name(&self) -> &'static str {
            "Gitea"
        }

        fn recognizes(&self, url: &str) -> bool {
            Hosts(&["git.example.com"]).serves(url)
        }

        fn parse_link(&self, link: &str) -> Option<Ref> {
            let segments = Hosts(&["git.example.com"]).segments_of(link)?;
            if segments.len() >= 4 && segments[2] == "pulls" {
                let (owner, repo) = owner_repo(&segments[..2])?;
                return Some(Ref {
                    owner,
                    repo,
                    number: segment_number(&segments, 3)?,
                });
            }
            None
        }

        fn noun(&self) -> &'static str {
            "pull request"
        }

        fn head_ref(&self, number: u32) -> Option<String> {
            Some(format!("refs/pull/{number}/head"))
        }
    }

    #[test]
    fn an_extension_forge_registers_and_is_used_like_a_built_in() {
        let mut host = crate::host::Host::new();
        host.forges.register(Gitea);
        let remotes = vec![remote(
            "origin",
            &["ssh://git@git.example.com:2222/foo/bar.git"],
        )];
        let pr = host.forges.pull_request("#3", &remotes).unwrap();
        assert_eq!(pr.forge, "Gitea");
        assert_eq!(pr.local_branch(), "pr/3");
        assert_eq!(pr.head_ref.as_deref(), Some("refs/pull/3/head"));

        let linked = host
            .forges
            .pull_request("https://git.example.com/foo/bar/pulls/8", &remotes)
            .unwrap();
        assert_eq!(linked.remote, "origin");
        assert_eq!(linked.number, 8);

        // Registering under a built-in's name replaces it: the seam is
        // correctable, not only extendable.
        struct GitHub2;
        impl Forge for GitHub2 {
            fn name(&self) -> &'static str {
                "GitHub"
            }
            fn recognizes(&self, _url: &str) -> bool {
                false
            }
            fn parse_link(&self, _link: &str) -> Option<Ref> {
                None
            }
            fn noun(&self) -> &'static str {
                "pull request"
            }
            fn head_ref(&self, _n: u32) -> Option<String> {
                None
            }
        }
        let before = host.forges.names().len();
        host.forges.register(GitHub2);
        assert_eq!(host.forges.names().len(), before);
        assert!(
            host.forges.forge_for_url("git@github.com:a/b").is_none(),
            "the replacement answers for GitHub now"
        );
    }
}
