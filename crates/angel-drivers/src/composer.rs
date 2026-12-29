//! Recognize empty input areas in Herdr's styled visible terminal snapshot.
//! Unrecognized layouts are treated as occupied, since silence alone cannot
//! distinguish an idle agent from an unfinished user message.
use angel_core::AgentType;

#[derive(Default)]
struct Row {
    text: String,
    cells: Vec<(char, bool)>,
    background: bool,
}

impl Row {
    fn parse(line: &str) -> Self {
        let mut row = Self::default();
        let mut dim = false;
        // Herdr serializes each styled run as reset + individual SGR codes.
        for (index, part) in line.split('\x1b').enumerate() {
            let text = if index == 0 {
                part
            } else if let Some((sgr, text)) = part.strip_prefix('[').and_then(|s| s.split_once('m'))
            {
                match sgr {
                    "0" | "22" => dim = false,
                    "2" => dim = true,
                    _ => {}
                }
                row.background |= sgr.starts_with("48;");
                text
            } else {
                // An unsupported terminal sequence must never look empty.
                part
            };
            row.text.push_str(text);
            row.cells.extend(text.chars().map(|ch| (ch, dim)));
        }
        row
    }

    fn empty_after(&self, marker: char) -> bool {
        let Some(index) = self.cells.iter().position(|(ch, _)| *ch == marker) else {
            return false;
        };
        let remaining = &self.cells[index + 1..];
        remaining.iter().all(|(ch, dim)| ch.is_whitespace() || *dim)
    }

    fn rule(&self) -> bool {
        let text = self.text.trim();
        text.chars().count() >= 3 && text.chars().all(|ch| ch == '─')
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComposerState {
    Empty,
    Occupied(&'static str),
}

impl std::fmt::Display for ComposerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("empty"),
            Self::Occupied(reason) => f.write_str(reason),
        }
    }
}

pub(crate) fn inspect(agent: AgentType, panel: &str) -> ComposerState {
    let rows: Vec<_> = panel.lines().map(Row::parse).collect();
    match agent {
        AgentType::Codex => {
            // The input area is a colored block, with the live › (or ») marker on
            // its first text row. The faint suggestion is not user input.
            let Some(end) = rows.iter().rposition(|r| r.background) else {
                return ComposerState::Occupied("codex: no styled input block");
            };
            let start = rows[..end]
                .iter()
                .rposition(|r| !r.background)
                .map_or(0, |i| i + 1);
            let body = &rows[start..=end];
            let Some((index, marker)) = body.iter().enumerate().find_map(|(i, r)| {
                r.text
                    .trim_start()
                    .chars()
                    .next()
                    .filter(|ch| matches!(ch, '›' | '»'))
                    .map(|ch| (i, ch))
            }) else {
                return ComposerState::Occupied("codex: prompt marker missing");
            };
            if !body[..index].iter().all(|r| r.text.trim().is_empty()) {
                return ComposerState::Occupied("codex: text above prompt marker");
            }
            if !body[index].empty_after(marker) {
                return ComposerState::Occupied("codex: non-empty input line");
            }
            if !body[index + 1..].iter().all(|r| r.text.trim().is_empty()) {
                return ComposerState::Occupied("codex: multiline draft");
            }
            ComposerState::Empty
        }
        AgentType::ClaudeCode | AgentType::Antigravity => {
            let marker = if agent == AgentType::ClaudeCode {
                '❯'
            } else {
                '>'
            };
            // Claude and agy use a prompt between horizontal rules. A draft
            // can span several rows, including a blank first line.
            let Some(mut end) = rows.iter().rposition(Row::rule) else {
                return ComposerState::Occupied("rule-box: closing rule missing");
            };
            // Antigravity can display a Swarm status row below the
            // composer, with its own closing rule.
            if agent == AgentType::Antigravity
                && end >= 2
                && rows[end - 2].rule()
                && rows[end - 1].text.trim_start().starts_with("● Swarm(")
                && rows[end - 1]
                    .text
                    .trim_end()
                    .ends_with("alt+s board · alt+x dismiss")
            {
                end -= 2;
            }
            let Some(start) = rows[..end].iter().rposition(Row::rule) else {
                return ComposerState::Occupied("rule-box: opening rule missing");
            };
            let body = &rows[start + 1..end];
            let Some(first) = body.first() else {
                return ComposerState::Occupied("rule-box: empty prompt block");
            };
            if !first.text.trim_start().starts_with(marker) {
                return ComposerState::Occupied("rule-box: prompt marker missing");
            }
            if !first.empty_after(marker) {
                return ComposerState::Occupied("rule-box: non-empty input line");
            }
            if !body[1..].iter().all(|r| r.text.trim().is_empty()) {
                return ComposerState::Occupied("rule-box: multiline draft");
            }
            ComposerState::Empty
        }
        AgentType::Gemini => {
            // Gemini's prompt is a bordered input box. Check every interior
            // line; the last box must contain the prompt marker.
            let Some(end) = rows.iter().rposition(|r| {
                r.text.trim_start().starts_with('╰') || r.text.trim_start().starts_with('└')
            }) else {
                return ComposerState::Occupied("gemini: closing border missing");
            };
            let Some(start) = rows[..end].iter().rposition(|r| {
                r.text.trim_start().starts_with('╭') || r.text.trim_start().starts_with('┌')
            }) else {
                return ComposerState::Occupied("gemini: opening border missing");
            };
            let body = &rows[start + 1..end];
            let Some(first) = body.first() else {
                return ComposerState::Occupied("gemini: empty prompt block");
            };
            let text = first.text.trim().trim_matches('│').trim();
            let first_empty = text == ">"
                || (text == "> Type your message or @path/to/file"
                    && first
                        .cells
                        .iter()
                        .skip_while(|(ch, _)| *ch != '>')
                        .skip(1)
                        .all(|(ch, dim)| ch.is_whitespace() || *ch == '│' || *dim));
            if !first_empty {
                return ComposerState::Occupied("gemini: prompt not empty or unrecognized");
            }
            if !body[1..]
                .iter()
                .all(|r| r.text.trim().trim_matches('│').trim().is_empty())
            {
                return ComposerState::Occupied("gemini: multiline draft");
            }
            ComposerState::Empty
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use angel_core::Typing;

    fn typing(agent: AgentType, panel: &str) -> Typing {
        match inspect(agent, panel) {
            ComposerState::Empty => Typing::Idle,
            ComposerState::Occupied(_) => Typing::Active,
        }
    }

    #[test]
    fn codex_placeholder_and_draft() {
        let blank = "\x1b[0m\x1b[48;2;65;69;76m   \x1b[0m";
        let footer = "  GPT-6 medium · ~/DEV";
        for marker in ['›', '»'] {
            let prefix = format!("\x1b[0m\x1b[48;2;65;69;76m{marker} ");
            for (input, expected) in [
                ("\x1b[2mAsk Codex to do anything\x1b[0m", Typing::Idle),
                ("Ask Codex to do anything", Typing::Active),
                ("unfinished message", Typing::Active),
            ] {
                let panel = format!("old output\n{prefix}{input}\n{blank}\n{footer}");
                assert_eq!(typing(AgentType::Codex, &panel), expected);
            }
            let multiline =
                format!("{prefix}\n\x1b[48;2;65;69;76m   second line\n{blank}\n{footer}");
            assert_eq!(typing(AgentType::Codex, &multiline), Typing::Active);
        }
        assert_eq!(typing(AgentType::Codex, "old output"), Typing::Active);
    }

    #[test]
    fn prompt_boxes_check_all_lines() {
        for (agent, marker) in [(AgentType::ClaudeCode, '❯'), (AgentType::Antigravity, '>')] {
            let panel =
                |input: &str| format!("old output\n─────\n{marker}{input}\n─────\n? for shortcuts");
            assert_eq!(typing(agent, &panel("")), Typing::Idle);
            assert_eq!(typing(agent, &panel(" unfinished")), Typing::Active);
            assert_eq!(typing(agent, &panel("\n   continuation")), Typing::Active);
        }
        assert_eq!(
            typing(AgentType::Gemini, "╭────╮\n│ >  │\n╰────╯"),
            Typing::Idle
        );
        assert_eq!(
            typing(AgentType::Gemini, "╭────╮\n│ >  │\n│  draft │\n╰────╯"),
            Typing::Active
        );
    }

    #[test]
    fn antigravity_swarm_status_below_prompt() {
        let panel = |input: &str| {
            format!(
                "old output\n─────\n>{input}\n─────\n  \x1b[38;5;2m●\x1b[0m Swarm(search)  Done · 67 posts · alt+s board · alt+x dismiss\n─────\n? for shortcuts"
            )
        };
        assert_eq!(typing(AgentType::Antigravity, &panel("")), Typing::Idle);
        assert_eq!(
            typing(AgentType::Antigravity, &panel(" draft")),
            Typing::Active
        );
        assert_eq!(
            typing(AgentType::Antigravity, &panel("\n   continuation")),
            Typing::Active
        );
        let unknown_footer = panel("").replace("●", "?");
        assert_eq!(
            typing(AgentType::Antigravity, &unknown_footer),
            Typing::Active
        );
        assert_eq!(
            inspect(AgentType::Antigravity, &unknown_footer),
            ComposerState::Occupied("rule-box: prompt marker missing")
        );
        assert_eq!(
            inspect(AgentType::Antigravity, &panel(" draft")),
            ComposerState::Occupied("rule-box: non-empty input line")
        );
        assert_eq!(
            inspect(AgentType::Codex, "old output"),
            ComposerState::Occupied("codex: no styled input block")
        );
        assert_eq!(
            inspect(AgentType::Gemini, "old output"),
            ComposerState::Occupied("gemini: closing border missing")
        );
    }
}
