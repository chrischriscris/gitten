//! Agents: which program wrote a message, as a seam.
//!
//! Review's AI messages carry an author, and until now that author was the
//! first word of the configured ask command shown verbatim — `/bin/sh` for a
//! wrapper script, a full path for an installed binary. The identity of the
//! agent behind a command is a fact about two strings (the command the user
//! configured, the names agents' binaries go by), so it belongs here, pure
//! and windowless, where every client resolves it the same way. What a
//! client draws for an identity — a mark, a glyph — stays in the client:
//! core hands over the id, the client maps id to mark.
//!
//! An entry is data, not a trait: a stable `id` a client can key a mark on,
//! the display `name`, and the executable file names that identify it.
//! [`Agents::builtin`] ships the known agents; [`Agents::register`] adds or
//! corrects one (a later registration under an id replaces it, as
//! everywhere on `Host`), and `gitten.toml`'s `[[agents]]` tables register
//! through the same call — see `docs/extending.md` §15.
//!
//! Matching is on the *file name* of a word, case-insensitively, so
//! `/opt/homebrew/bin/claude`, `Claude` and `claude.exe` are the same agent,
//! and a generic launcher first (`sh -c …`, `env …`, `npx …`) is looked
//! through: the first remaining word naming a known agent is the author.
//! An unknown command resolves to itself — the first word's file name as
//! the display name, never a full path — with an empty id, which is how a
//! client knows to draw its generic mark.

/// One known agent: who a command belongs to, whichever binary spelled it.
///
/// `codex` and `chatgpt` are two entries with one mark behind them in the
/// window: the commands are different programs a reader chose between, so
/// they keep their own names, and the id is per command rather than per
/// company precisely so registering one cannot replace the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// The stable id a client keys its mark on: `claude`, `codex`, …
    pub id: String,
    /// What a reader is shown: `Claude`, `Codex`, …
    pub name: String,
    /// Executable file names that identify this agent, lowercased.
    pub executables: Vec<String>,
}

impl Agent {
    /// Builds an entry, normalising each executable to the file name it
    /// would be matched by — a config entry may spell one as a path.
    pub fn new(id: &str, name: &str, executables: &[&str]) -> Self {
        Agent {
            id: id.to_string(),
            name: name.to_string(),
            executables: executables.iter().map(|e| file_key(e)).collect(),
        }
    }

    fn claims(&self, word: &str) -> bool {
        let key = file_key(word);
        !key.is_empty() && self.executables.iter().any(|e| e == &key)
    }
}

/// The answer to "who wrote this": a known agent's id and name, or an
/// unknown command's file name with an empty id. Resolved once, when the
/// host loads or a screen restores its threads — never per frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The agent's id, empty when no registered agent claimed the command.
    pub id: String,
    /// The display name: the agent's name, or the command's file name.
    pub name: String,
}

impl Identity {
    /// Whether a registered agent claimed this identity — whether a client
    /// has a mark of its own to draw rather than the generic one.
    pub fn known(&self) -> bool {
        !self.id.is_empty()
    }

    fn agent(agent: &Agent) -> Self {
        Identity {
            id: agent.id.clone(),
            name: agent.name.clone(),
        }
    }

    fn unknown(name: &str) -> Self {
        Identity {
            id: String::new(),
            name: name.to_string(),
        }
    }
}

/// Every agent this client knows, in registration order. A later
/// registration under an id replaces the earlier one, as everywhere on
/// `Host`: a built-in can be corrected, a new one added beside them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Agents {
    agents: Vec<Agent>,
}

impl Agents {
    /// The shipped agents: Claude, the two OpenAI commands, opencode, Pi
    /// and Gemini — the ones a reader plausibly configured as
    /// `[review] ask`. Anything else resolves to itself until registered.
    pub fn builtin() -> Self {
        let mut agents = Agents::default();
        agents.register(Agent::new("claude", "Claude", &["claude"]));
        agents.register(Agent::new("codex", "Codex", &["codex"]));
        agents.register(Agent::new("chatgpt", "ChatGPT", &["chatgpt"]));
        agents.register(Agent::new("opencode", "opencode", &["opencode"]));
        agents.register(Agent::new("pi", "Pi", &["pi"]));
        agents.register(Agent::new("gemini", "Gemini", &["gemini"]));
        agents
    }

    /// Adds an agent, replacing a same-id one: registering is how an
    /// extension — or a `[[agents]]` table in the config file — brings its
    /// agent, and correcting is the same call.
    pub fn register(&mut self, agent: Agent) {
        match self
            .agents
            .iter_mut()
            .find(|a| a.id.eq_ignore_ascii_case(&agent.id))
        {
            Some(slot) => *slot = agent,
            None => self.agents.push(agent),
        }
    }

    /// Every registered agent, in registration order.
    pub fn agents(&self) -> &[Agent] {
        &self.agents
    }

    /// The agent registered under `id`, if any.
    pub fn get(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id.eq_ignore_ascii_case(id))
    }

    /// The agent a single word names — by its file name, case aside — if
    /// one does. The per-word lookup [`Agents::resolve`] is built from,
    /// and the answer for a plain name a branch prefix or a label carries.
    pub fn lookup(&self, word: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.claims(word))
    }

    /// Who a command is: the agent its first word names, looked through
    /// when the first word is only a launcher (`sh`, `env`, `npx`, … —
    /// [`LAUNCHERS`]), or the first word itself when nobody claims it.
    ///
    /// Looking through a launcher scans the words after it — tokens of a
    /// `sh -c "…"` argument included — for the first naming a known agent,
    /// so each of `["sh", "-c", "claude -p"]`, `["env", "X=1", "codex"]`
    /// and `["npx", "opencode"]` resolves to the agent it runs. Scanning
    /// stops at that first hit: an argument later in the command naming
    /// another agent is a topic, not the author. An empty command
    /// resolves to an empty name; the caller decides what an unconfigured
    /// author is called.
    pub fn resolve(&self, command: &[String]) -> Identity {
        let Some(first) = command.first() else {
            return Identity::unknown("");
        };
        if let Some(agent) = self.lookup(first) {
            return Identity::agent(agent);
        }
        if LAUNCHERS.contains(&file_key(first).as_str()) {
            for word in command[1..].iter().flat_map(|w| w.split_whitespace()) {
                if let Some(agent) = self.lookup(word.trim_matches(['"', '\''])) {
                    return Identity::agent(agent);
                }
            }
        }
        Identity::unknown(file_name(first))
    }

    /// Who a plain name is: the agent it names by file name, or the name
    /// itself as an unknown identity. For the one-word inputs a command
    /// is not — a branch's `claude/` prefix, say.
    pub fn resolve_name(&self, name: &str) -> Identity {
        match self.lookup(name) {
            Some(agent) => Identity::agent(agent),
            None => Identity::unknown(file_name(name)),
        }
    }
}

/// First words that only launch another program: the agent is whatever
/// follows. Data rather than a match arm, beside the built-ins it serves —
/// a launcher a reader actually uses is one entry here.
pub const LAUNCHERS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "env", "npx", "bunx", "pnpm", "yarn", "node", "bun", "deno", "uvx",
];

/// The file name of a word: everything after the last path separator, `/`
/// or `\` — a command is spelled the way the reader's shell spelled it,
/// on whichever platform.
fn file_name(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

/// The spelling a word is matched by: its file name, lowercased, one
/// trailing extension taken off — `Claude`, `/bin/claude.exe` and a
/// launcher's `chatgpt.js` script are one key, and an executable
/// registered as `aider.py` matches the same way.
fn file_key(word: &str) -> String {
    let name = file_name(word).to_lowercase();
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => name[..at].to_string(),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_bare_name_resolves_to_its_agent() {
        let agents = Agents::builtin();
        let id = agents.resolve(&cmd(&["claude", "-p"]));
        assert_eq!(id.id, "claude");
        assert_eq!(id.name, "Claude");
        assert!(id.known());
        assert_eq!(agents.resolve(&cmd(&["codex", "exec"])).name, "Codex");
        assert_eq!(agents.resolve(&cmd(&["chatgpt"])).name, "ChatGPT");
        assert_eq!(agents.resolve(&cmd(&["opencode"])).name, "opencode");
        assert_eq!(agents.resolve(&cmd(&["pi", "-p"])).name, "Pi");
        assert_eq!(agents.resolve(&cmd(&["gemini"])).name, "Gemini");
        // Two entries, one id space: correcting one cannot lose the other.
        assert_eq!(agents.get("codex").unwrap().name, "Codex");
        assert_eq!(agents.get("chatgpt").unwrap().name, "ChatGPT");
    }

    #[test]
    fn a_path_resolves_by_its_file_name() {
        let agents = Agents::builtin();
        assert_eq!(
            agents
                .resolve(&cmd(&["/opt/homebrew/bin/claude", "-p"]))
                .name,
            "Claude"
        );
        assert_eq!(agents.resolve(&cmd(&["/usr/local/bin/codex"])).id, "codex");
        assert_eq!(agents.resolve(&cmd(&["./codex"])).name, "Codex");
        assert_eq!(
            agents.resolve(&cmd(&["C:\\tools\\claude.exe"])).name,
            "Claude"
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let agents = Agents::builtin();
        assert_eq!(agents.resolve(&cmd(&["CLAUDE"])).name, "Claude");
        assert_eq!(agents.resolve(&cmd(&["Codex"])).name, "Codex");
        assert_eq!(agents.resolve(&cmd(&["/BIN/OpenCode"])).name, "opencode");
        assert_eq!(agents.resolve(&cmd(&["claude.EXE"])).name, "Claude");
    }

    #[test]
    fn a_launcher_is_looked_through_for_the_agent_it_runs() {
        let agents = Agents::builtin();
        for (command, name) in [
            (vec!["sh", "-c", "claude -p"], "Claude"),
            (vec!["bash", "-lc", "/opt/bin/gemini"], "Gemini"),
            (vec!["env", "FOO=bar", "codex", "exec"], "Codex"),
            (vec!["env", "claude"], "Claude"),
            (vec!["npx", "opencode"], "opencode"),
            (vec!["bunx", "pi", "-p"], "Pi"),
            (vec!["node", "/usr/local/lib/chatgpt.js"], "ChatGPT"),
        ] {
            let id = agents.resolve(&cmd(&command));
            assert_eq!(id.name, name, "{command:?}");
        }
        // `/path/to/guide.sh` names no known agent: the launcher itself is
        // the unknown author, by its file name rather than its path.
        let id = agents.resolve(&cmd(&["sh", "/path/to/guide.sh"]));
        assert_eq!(id.name, "sh");
        assert!(!id.known());
        // The first agent a launcher's words name wins; a later one is an
        // argument, not the author.
        assert_eq!(
            agents.resolve(&cmd(&["sh", "-c", "claude -p gemini"])).name,
            "Claude"
        );
    }

    #[test]
    fn an_unknown_command_shows_its_file_name_never_its_path() {
        let agents = Agents::builtin();
        let id = agents.resolve(&cmd(&["/bin/sh"]));
        assert_eq!(id.name, "sh");
        assert_eq!(id.id, "");
        assert!(!id.known());
        assert_eq!(
            agents
                .resolve(&cmd(&["/Users/x/bin/my-agent", "--flag"]))
                .name,
            "my-agent"
        );
        // An agent named only as an argument to a real first word is not
        // the author: looking through is a launcher's privilege alone.
        assert_eq!(agents.resolve(&cmd(&["my-tool", "claude"])).name, "my-tool");
    }

    #[test]
    fn an_empty_command_resolves_to_an_empty_name() {
        let agents = Agents::builtin();
        let id = agents.resolve(&[]);
        assert_eq!(id.name, "");
        assert!(!id.known());
        assert_eq!(agents.resolve(&cmd(&[""])).name, "");
    }

    #[test]
    fn a_plain_name_resolves_like_a_command_word() {
        let agents = Agents::builtin();
        assert_eq!(agents.resolve_name("claude").name, "Claude");
        assert_eq!(agents.resolve_name("agent").name, "agent");
        assert!(!agents.resolve_name("agent").known());
    }

    /// An agent no built-in knows: the swap test §15 owes. It registers
    /// beside the built-ins and is resolved-to like one, launcher and all;
    /// registering under a built-in's id corrects it rather than doubling.
    #[test]
    fn a_registered_agent_resolves_like_a_built_in() {
        let mut agents = Agents::builtin();
        agents.register(Agent::new("aider", "Aider", &["aider"]));
        let id = agents.resolve(&cmd(&["/home/x/.local/bin/aider"]));
        assert_eq!((id.id.as_str(), id.name.as_str()), ("aider", "Aider"));
        assert_eq!(
            agents.resolve(&cmd(&["sh", "-c", "aider --model x"])).name,
            "Aider"
        );

        let before = agents.agents().len();
        agents.register(Agent::new("aider", "Aider 2", &["aider2"]));
        assert_eq!(agents.agents().len(), before, "same id replaces");
        assert_eq!(agents.resolve(&cmd(&["aider2"])).name, "Aider 2");
        assert_eq!(agents.resolve(&cmd(&["aider"])).name, "aider");
    }
}
