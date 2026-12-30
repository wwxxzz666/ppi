use ppi_core::{ModelSpec, ProviderCompat};

use crate::catalog::ProviderPreset;

/// Returns all 12 built-in OpenAI-compatible provider presets.
pub(crate) fn builtin_presets() -> Vec<ProviderPreset> {
    let ds = ProviderCompat::deepseek_default();
    let oai = ProviderCompat::openai_default();
    let o3 = ProviderCompat {
        use_max_completion_tokens: true,
        ..ProviderCompat::openai_default()
    };

    vec![
        preset(
            "deepseek",
            "DeepSeek",
            "https://api.deepseek.com/v1",
            "DEEPSEEK_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("deepseek-chat", "deepseek", "DeepSeek Chat", 128_000, 8_192, false, ds.clone()),
                spec("deepseek-reasoner", "deepseek", "DeepSeek Reasoner", 128_000, 65_536, true, ds.clone()),
            ],
        ),
        preset(
            "mimo",
            "Xiaomi MiMo Token Plan CN",
            "https://token-plan-cn.xiaomimimo.com/v1",
            "MIMO_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("mimo-v2.6-pro", "mimo", "MiMo V2.6 Pro", 262_144, 32_768, true, ds.clone()),
                spec("mimo-v2.6-flash", "mimo", "MiMo V2.6 Flash", 262_144, 32_768, true, ds.clone()),
                spec(
                    "mimo-v2.6-pro-ultraspeed",
                    "mimo",
                    "MiMo V2.6 Pro UltraSpeed",
                    262_144,
                    32_768,
                    true,
                    ds.clone(),
                ),
            ],
        ),
        preset(
            "mimo-sgp",
            "Xiaomi MiMo Token Plan SGP",
            "https://token-plan-sgp.xiaomimimo.com/v1",
            "MIMO_SGP_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("mimo-v2.6-pro", "mimo-sgp", "MiMo V2.6 Pro", 262_144, 32_768, true, ds.clone()),
                spec("mimo-v2.6-flash", "mimo-sgp", "MiMo V2.6 Flash", 262_144, 32_768, true, ds.clone()),
            ],
        ),
        preset(
            "openai",
            "OpenAI",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
            true,
            oai.clone(),
            vec![
                spec("gpt-4o", "openai", "GPT-4o", 128_000, 16_384, false, oai.clone()),
                spec("gpt-4.1", "openai", "GPT-4.1", 1_047_576, 32_768, false, oai),
                spec("o3-mini", "openai", "o3-mini", 200_000, 100_000, true, o3),
            ],
        ),
        preset(
            "openrouter",
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("anthropic/claude-sonnet-4", "openrouter", "Claude Sonnet 4", 200_000, 16_384, true, ds.clone()),
                spec("openai/gpt-4.1", "openrouter", "GPT-4.1", 1_047_576, 32_768, false, ds.clone()),
                spec("deepseek/deepseek-r1", "openrouter", "DeepSeek R1", 128_000, 32_768, true, ds.clone()),
            ],
        ),
        preset(
            "siliconflow",
            "SiliconFlow 硅基流动",
            "https://api.siliconflow.cn/v1",
            "SILICONFLOW_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("deepseek-ai/DeepSeek-V3", "siliconflow", "DeepSeek V3", 128_000, 8_192, false, ds.clone()),
                spec("deepseek-ai/DeepSeek-R1", "siliconflow", "DeepSeek R1", 128_000, 16_384, true, ds.clone()),
                spec(
                    "Qwen/Qwen2.5-Coder-32B-Instruct",
                    "siliconflow",
                    "Qwen2.5 Coder 32B",
                    128_000,
                    8_192,
                    false,
                    ds.clone(),
                ),
            ],
        ),
        preset(
            "kimi",
            "Moonshot Kimi",
            "https://api.moonshot.cn/v1",
            "MOONSHOT_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("kimi-k2-0905-preview", "kimi", "Kimi K2", 256_000, 32_768, false, ds.clone()),
                spec("kimi-k2-thinking", "kimi", "Kimi K2 Thinking", 256_000, 32_768, true, ds.clone()),
            ],
        ),
        preset(
            "zhipu",
            "Zhipu 智谱 GLM",
            "https://open.bigmodel.cn/api/paas/v4",
            "ZHIPU_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("glm-4.5", "zhipu", "GLM-4.5", 128_000, 16_384, true, ds.clone()),
                spec("glm-4.5-air", "zhipu", "GLM-4.5 Air", 128_000, 16_384, true, ds.clone()),
            ],
        ),
        preset(
            "minimax",
            "MiniMax",
            "https://api.minimaxi.com/v1",
            "MINIMAX_API_KEY",
            true,
            ds.clone(),
            vec![spec("MiniMax-M1", "minimax", "MiniMax M1", 1_000_000, 32_768, true, ds.clone())],
        ),
        preset(
            "qwen",
            "Alibaba Qwen 阿里百炼",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "DASHSCOPE_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("qwen3-coder-plus", "qwen", "Qwen3 Coder Plus", 1_000_000, 65_536, false, ds.clone()),
                spec("qwen-plus", "qwen", "Qwen Plus", 128_000, 16_384, true, ds.clone()),
                spec("qwq-32b", "qwen", "QwQ 32B", 128_000, 16_384, true, ds.clone()),
            ],
        ),
        preset(
            "volcengine",
            "Volcengine 火山方舟",
            "https://ark.cn-beijing.volces.com/api/v3",
            "ARK_API_KEY",
            true,
            ds.clone(),
            vec![
                spec("deepseek-v3", "volcengine", "DeepSeek V3", 128_000, 16_384, false, ds.clone()),
                spec("doubao-seed-1-6", "volcengine", "Doubao Seed 1.6", 256_000, 32_768, true, ds.clone()),
            ],
        ),
        preset(
            "ollama",
            "Ollama (Local)",
            "http://127.0.0.1:11434/v1",
            "",
            false,
            ds.clone(),
            vec![
                spec("qwen2.5-coder:14b", "ollama", "Qwen2.5 Coder 14B", 128_000, 8_192, false, ds.clone()),
                spec("deepseek-r1:14b", "ollama", "DeepSeek R1 14B", 128_000, 8_192, true, ds),
            ],
        ),
    ]
}

fn preset(
    id: &str,
    name: &str,
    base_url: &str,
    api_key_env: &str,
    requires_api_key: bool,
    compat: ProviderCompat,
    models: Vec<ModelSpec>,
) -> ProviderPreset {
    ProviderPreset {
        id: id.to_string(),
        name: name.to_string(),
        base_url: base_url.to_string(),
        api_key_env: api_key_env.to_string(),
        requires_api_key,
        compat,
        models,
    }
}

fn spec(
    id: &str,
    provider: &str,
    name: &str,
    context_window: u32,
    max_output_tokens: u32,
    supports_thinking: bool,
    compat: ProviderCompat,
) -> ModelSpec {
    ModelSpec {
        id: id.to_string(),
        provider: provider.to_string(),
        name: name.to_string(),
        context_window,
        max_output_tokens,
        supports_thinking,
        compat,
    }
}
