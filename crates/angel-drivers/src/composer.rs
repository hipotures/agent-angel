//! Recognize empty input areas in Herdr's styled visible terminal snapshot.
//! Unrecognized layouts are treated as occupied, since silence alone cannot
//! distinguish an idle agent from an unfinished user message.
use angel_core::{AgentType, Typing};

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

pub(crate) fn typing(agent: AgentType, panel: &str) -> Typing {
    let rows: Vec<_> = panel.lines().map(Row::parse).collect();
    let empty = match agent {
        AgentType::Codex => {
            // The input area is a colored block, with the live › marker on
            // its first text row. The faint suggestion is not user input.
            rows.iter().rposition(|r| r.background).is_some_and(|end| {
                let start = rows[..end]
                    .iter()
                    .rposition(|r| !r.background)
                    .map_or(0, |i| i + 1);
                let body = &rows[start..=end];
                body.iter()
                    .position(|r| r.text.trim_start().starts_with('›'))
                    .is_some_and(|index| {
                        body[..index].iter().all(|r| r.text.trim().is_empty())
                            && body[index].empty_after('›')
                            && body[index + 1..].iter().all(|r| r.text.trim().is_empty())
                    })
            })
        }
        AgentType::ClaudeCode | AgentType::Antigravity => {
            let marker = if agent == AgentType::ClaudeCode {
                '❯'
            } else {
                '>'
            };
            // Claude and agy use a prompt between horizontal rules. A draft
            // can span several rows, including a blank first line.
            rows.iter().rposition(Row::rule).is_some_and(|mut end| {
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
                rows[..end]
                    .iter()
                    .rposition(Row::rule)
                    .is_some_and(|start| {
                        let body = &rows[start + 1..end];
                        body.first().is_some_and(|r| {
                            r.text.trim_start().starts_with(marker) && r.empty_after(marker)
                        }) && body[1..].iter().all(|r| r.text.trim().is_empty())
                    })
            })
        }
        AgentType::Gemini => {
            // Gemini's prompt is a bordered input box. Check every interior
            // line; the last box must contain the prompt marker.
            rows.iter()
                .rposition(|r| {
                    r.text.trim_start().starts_with('╰') || r.text.trim_start().starts_with('└')
                })
                .is_some_and(|end| {
                    rows[..end]
                        .iter()
                        .rposition(|r| {
                            r.text.trim_start().starts_with('╭')
                                || r.text.trim_start().starts_with('┌')
                        })
                        .is_some_and(|start| {
                            let body = &rows[start + 1..end];
                            body.first().is_some_and(|r| {
                                let text = r.text.trim().trim_matches('│').trim();
                                text == ">"
                                    || (text == "> Type your message or @path/to/file"
                                        && r.cells
                                            .iter()
                                            .skip_while(|(ch, _)| *ch != '>')
                                            .skip(1)
                                            .all(|(ch, dim)| {
                                                ch.is_whitespace() || *ch == '│' || *dim
                                            }))
                            }) && body[1..]
                                .iter()
                                .all(|r| r.text.trim().trim_matches('│').trim().is_empty())
                        })
                })
        }
    };
    if empty { Typing::Idle } else { Typing::Active }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_placeholder_and_draft() {
        let prefix = "\x1b[0m\x1b[48;2;65;69;76m› ";
        let blank = "\x1b[0m\x1b[48;2;65;69;76m   \x1b[0m";
        let footer = "  GPT-6 medium · ~/DEV";
        for (input, expected) in [
            ("\x1b[2mAsk Codex to do anything\x1b[0m", Typing::Idle),
            ("Ask Codex to do anything", Typing::Active),
            ("unfinished message", Typing::Active),
        ] {
            let panel = format!("old output\n{prefix}{input}\n{blank}\n{footer}");
            assert_eq!(typing(AgentType::Codex, &panel), expected);
        }
        let multiline = format!("{prefix}\n\x1b[48;2;65;69;76m   second line\n{blank}\n{footer}");
        assert_eq!(typing(AgentType::Codex, &multiline), Typing::Active);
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
    }
}
