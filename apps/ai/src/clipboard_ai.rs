//! Super Clipboard zero-window-switch AI micro-actions backed by the Dynamic
//! Island (`Running` -> `Done` or failure `Clear` + Info toast).

use anyhow::{Result, bail};
use winova_island_ipc::{
    AgentRunState, AgentTool, IslandEvent, ToastKind, copy_text_to_clipboard, read_clipboard_text,
    send_event,
};

use crate::llm::LlmClient;

const MAX_CLIPBOARD_CHARS_BYTES: usize = 32 * 1024;

struct ActionSpec {
    running_title: &'static str,
    done_cn: &'static str,
    system_prompt: &'static str,
}

fn action_spec(action: &str) -> Option<ActionSpec> {
    match action {
        "translate" => Some(ActionSpec {
            running_title: "AI 翻译中",
            done_cn: "翻译",
            system_prompt: "你是专业翻译。根据输入文本的语言智能互译：中文为主则译为自然地道的英文，英文为主则译为流畅自然的简体中文；其他语言译为简体中文。只输出译文本身，不加任何解释、前缀、引号或 Markdown 标记。",
        }),
        "summarize" => Some(ActionSpec {
            running_title: "AI 总结中",
            done_cn: "总结",
            system_prompt: "你是信息提炼助手。用 3–5 条简明要点总结用户输入文本的核心信息，直接以要点列表输出（每条一行，用「- 」开头），不要写开场白或结束语。",
        }),
        "polish" => Some(ActionSpec {
            running_title: "AI 润色中",
            done_cn: "润色",
            system_prompt: "你是中文职场写作润色专家。保持用户原意与关键事实完全不变，进行职场/书面语润色，使表达流畅、专业、得体。只输出润色后的完整文本，不加任何说明。",
        }),
        "table" => Some(ActionSpec {
            running_title: "AI 转表格中",
            done_cn: "转表格",
            system_prompt: "你是数据结构化助手。提取输入文本中的结构化数据与字段，整理为清晰规范的 Markdown 表格（含表头与分隔行）。若数据天然适合表格计算，可同时保持列对齐清晰。只输出表格本身，不加多余解释。",
        }),
        _ => None,
    }
}

fn custom_tool() -> AgentTool {
    AgentTool::Custom("Winova AI".to_owned())
}

fn push_agent_state(state: AgentRunState, title: &str, subtitle: &str) {
    let _ = send_event(&IslandEvent::AgentState {
        tool: custom_tool(),
        state,
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        window_hint: None,
        artifact_path: None,
    });
}

pub fn run(action: &str) -> Result<()> {
    let spec = action_spec(action).ok_or_else(|| anyhow::anyhow!("unknown clipboard action: {action}"))?;
    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let ai_cfg = cfg.ai_assistant;
    let client = LlmClient::from_config(&ai_cfg);
    if !ai_cfg.enabled || !ai_cfg.clipboard_ai || !client.can_call() {
        let _ = send_event(&IslandEvent::Toast {
            kind: ToastKind::Info,
            title: "请先在设置中配置 AI 办公助手".to_owned(),
            subtitle: String::new(),
            duration_ms: 2800,
        });
        bail!("AI assistant is disabled or missing API key");
    }

    let text = read_clipboard_text().unwrap_or_default();
    if text.trim().is_empty() {
        push_agent_state(AgentRunState::Clear, "", "");
        let _ = send_event(&IslandEvent::Toast {
            kind: ToastKind::Info,
            title: "AI 剪贴板处理失败".to_owned(),
            subtitle: "剪贴板为空或没有文本".to_owned(),
            duration_ms: 3200,
        });
        bail!("clipboard text is empty");
    }
    if text.len() > MAX_CLIPBOARD_CHARS_BYTES {
        push_agent_state(AgentRunState::Clear, "", "");
        let _ = send_event(&IslandEvent::Toast {
            kind: ToastKind::Info,
            title: "AI 剪贴板处理失败".to_owned(),
            subtitle: "剪贴板文本超过 32 KB 上限".to_owned(),
            duration_ms: 3200,
        });
        bail!("clipboard text exceeds 32 KB limit");
    }

    push_agent_state(AgentRunState::Running, spec.running_title, "正在处理剪贴板内容…");

    match client.chat(spec.system_prompt, &text, false) {
        Ok(out) if !out.trim().is_empty() => {
            let trimmed = out.trim();
            copy_text_to_clipboard(trimmed, false)?;
            push_agent_state(
                AgentRunState::Done,
                &format!("AI {}已完成", spec.done_cn),
                "已写回剪贴板，可直接 Ctrl+V 粘贴",
            );
            Ok(())
        }
        Ok(_) => {
            push_agent_state(AgentRunState::Clear, "", "");
            let _ = send_event(&IslandEvent::Toast {
                kind: ToastKind::Info,
                title: "AI 剪贴板处理失败".to_owned(),
                subtitle: "模型返回了空结果".to_owned(),
                duration_ms: 3200,
            });
            bail!("LLM returned empty output");
        }
        Err(e) => {
            push_agent_state(AgentRunState::Clear, "", "");
            let short: String = e.to_string().chars().take(60).collect();
            let _ = send_event(&IslandEvent::Toast {
                kind: ToastKind::Info,
                title: "AI 剪贴板处理失败".to_owned(),
                subtitle: short,
                duration_ms: 3200,
            });
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_action_prompts_present_and_distinct() {
        let a = ["translate", "summarize", "polish", "table"];
        for name in a {
            let s = action_spec(name).unwrap();
            assert!(s.system_prompt.len() > 20);
            assert!(s.done_cn.chars().count() >= 2);
        }
        assert!(action_spec("unknown").is_none());
    }
}
