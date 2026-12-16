//! `prova learn --llms` and `--llms-full`: the teaching surface as plain text, for an agent that has no
//! prova MCP server to ask (docs/design/agent-ergonomics.md#llms-txt-is-the-shipped-surface). Both are
//! rendered from what the binary embeds, outside any project, so each release can attach the pair its
//! own build made.

use crate::learn::{self, RenderEnv, Topic, Transport};

const REPO: &str = "https://github.com/prova-rs/prova";

const SUMMARY: &str = "Prova is a black-box acceptance-test runner: proofs are Lua files that boot a real \
     system and probe it with shell, HTTP and filesystem assertions, shipped as one static binary.";

/// Where this version's full file is published: its release, or the latest release for a dev build.
fn full_url(version: &str) -> String {
    if version.contains('+') {
        format!("{REPO}/releases/latest/download/llms-full.txt")
    } else {
        format!("{REPO}/releases/download/v{version}/llms-full.txt")
    }
}

/// The `llms.txt` index: what prova is, its topics, and the full file for this version.
pub fn index(version: &str) -> String {
    let mut out = vec![
        "# Prova".to_string(),
        String::new(),
        format!("> {SUMMARY}"),
        String::new(),
        format!(
            "This index is for prova {version}. The full file holds the agent skill, every `prova learn` topic \
             and the Lua API stubs. With prova installed, `prova learn <topic>` and `prova introspect <name>` \
             answer the same questions locally."
        ),
        String::new(),
        "## Docs".to_string(),
        String::new(),
        format!("- [Everything]({}): the skill, every topic and the Lua API, in one file", full_url(version)),
        format!("- [Source]({REPO}): the repository, its README and design docs"),
        String::new(),
        "## Topics (each a section of the full file)".to_string(),
        String::new(),
        format!("- `{}`: {}", learn::SKILL_KEY, learn::SKILL_HOOK),
    ];
    out.extend(Topic::ALL.iter().map(|t| format!("- `{}`: {}", t.key(), t.hook())));
    out.join("\n")
}

/// The full file: the skill, each topic as `prova learn <topic>` renders it outside a project, and
/// the LuaCATS stubs `introspect` reads.
pub fn full(version: &str) -> String {
    let env = RenderEnv::nowhere();
    let mut out = vec![
        format!("# Prova {version}: the full reference"),
        String::new(),
        format!("> {SUMMARY}"),
        String::new(),
        format!("## prova learn {}", learn::SKILL_KEY),
        String::new(),
        crate::SKILL.trim_end().to_string(),
    ];
    for topic in Topic::ALL {
        out.extend([
            String::new(),
            format!("## prova learn {}", topic.key()),
            String::new(),
            learn::render(*topic, &env, Transport::Cli).trim_end().to_string(),
        ]);
    }
    out.extend([String::new(), "## The Lua API (LuaCATS stubs, as `prova introspect` reads them)".to_string()]);
    for (name, text) in prova_core::help::CORE_STUBS {
        out.extend([
            String::new(),
            format!("### {name}"),
            String::new(),
            "```lua".to_string(),
            text.trim_end().to_string(),
            "```".to_string(),
        ]);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_links_its_own_full_file_and_a_dev_build_the_latest() {
        assert_eq!(full_url("0.30.33"), "https://github.com/prova-rs/prova/releases/download/v0.30.33/llms-full.txt");
        assert_eq!(
            full_url("0.30.33+dev.abc"),
            "https://github.com/prova-rs/prova/releases/latest/download/llms-full.txt"
        );
    }
}
