//! How the user pays for each harness — which decides the unit raum shows:
//! percent of a plan window for subscriptions, tokens and dollars for API
//! keys and credits.
//!
//! Signals, strongest first:
//!
//! * **Claude Code** — plan-limit readings from its status line exist only
//!   for claude.ai subscribers (Claude Code documents `rate_limits` as null
//!   for API-key, Bedrock and Vertex sessions). Otherwise an API key /
//!   `apiKeyHelper` / third-party provider configured in Claude Code's
//!   `settings.json` `env` or raum's own environment means metered API;
//!   otherwise the account Claude Code caches in `~/.claude.json`
//!   (`oauthAccount.billingType`, `organizationType`, rate-limit tier).
//!   Only those plan fields are read — never e-mail, names or tokens.
//! * **Codex** — every `token_count` event carries `rate_limits` with
//!   `plan_type` and, for credit-billed workspaces, `credits.has_credits`.
//!   Plan windows present → subscription; windows absent with credits →
//!   credits. Codex writes no `rate_limits` at all with an API key (inferred
//!   from the protocol; not observable on this machine).
//! * **OpenCode** — mixes providers per message and records each message's
//!   cost itself; raum shows that cost.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use super::types::{BillingInfo, BillingMode, LimitObservation};

#[derive(Deserialize, Default)]
#[serde(default)]
struct ClaudeJson {
    #[serde(rename = "oauthAccount")]
    oauth_account: Option<OAuthAccount>,
}

/// The plan-related fields of Claude Code's cached account. Everything else
/// in `oauthAccount` (e-mail, names, ids) is deliberately not deserialized.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OAuthAccount {
    #[serde(rename = "billingType")]
    billing_type: Option<String>,
    #[serde(rename = "organizationType")]
    organization_type: Option<String>,
    #[serde(rename = "planDisplayName")]
    plan_display_name: Option<String>,
    #[serde(rename = "userRateLimitTier")]
    user_rate_limit_tier: Option<String>,
    #[serde(rename = "organizationRateLimitTier")]
    organization_rate_limit_tier: Option<String>,
}

/// What Claude Code's own config says about the account.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeAccount {
    pub subscription: bool,
    pub plan: Option<String>,
}

/// `default_claude_max_20x` → `Max 20x`, `claude_pro` → `Pro`.
fn plan_label(tier: Option<&str>, org_type: Option<&str>, display: Option<&str>) -> Option<String> {
    let from_tier = tier.and_then(|t| {
        let t = t.to_ascii_lowercase();
        if let Some(i) = t.find("max_") {
            let mult = t[i + 4..].split('_').next().unwrap_or_default();
            return Some(format!("Max {mult}"));
        }
        t.contains("pro").then(|| "Pro".to_string())
    });
    let from_org = org_type.and_then(|o| match o {
        "claude_pro" => Some("Pro".to_string()),
        "claude_max" => Some("Max".to_string()),
        "claude_team" => Some("Team".to_string()),
        "claude_enterprise" => Some("Enterprise".to_string()),
        _ => None,
    });
    from_tier
        .or(from_org)
        .or_else(|| display.map(str::to_string))
}

/// Parse the account fields out of `~/.claude.json` (a large file; only the
/// `oauthAccount` object is materialised).
#[must_use]
pub fn parse_claude_account(raw: &[u8]) -> Option<ClaudeAccount> {
    let parsed: ClaudeJson = serde_json::from_slice(raw).ok()?;
    let a = parsed.oauth_account?;
    let subscription = a
        .billing_type
        .as_deref()
        .is_some_and(|b| b.contains("subscription"))
        || a.organization_type
            .as_deref()
            .is_some_and(|o| o.starts_with("claude_"));
    let tier = a
        .user_rate_limit_tier
        .as_deref()
        .or(a.organization_rate_limit_tier.as_deref());
    Some(ClaudeAccount {
        subscription,
        plan: plan_label(
            tier,
            a.organization_type.as_deref(),
            a.plan_display_name.as_deref(),
        ),
    })
}

/// Does Claude Code's `settings.json` route requests through an API key or a
/// third-party provider? Returns the reason when it does.
#[must_use]
pub fn claude_settings_api_reason(raw: &[u8]) -> Option<&'static str> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    if v.get("apiKeyHelper")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Some("apiKeyHelper in Claude Code settings");
    }
    let env = v.get("env")?;
    let set = |k: &str| {
        env.get(k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s != "0")
    };
    if set("ANTHROPIC_API_KEY") || set("ANTHROPIC_AUTH_TOKEN") {
        Some("API key in Claude Code settings")
    } else if set("CLAUDE_CODE_USE_BEDROCK")
        || set("CLAUDE_CODE_USE_VERTEX")
        || set("CLAUDE_CODE_USE_FOUNDRY")
    {
        Some("third-party provider in Claude Code settings")
    } else {
        None
    }
}

/// Inputs for [`claude_billing`], gathered by the caller (file reads and
/// environment are side effects this module stays out of).
#[derive(Debug, Clone, Default)]
pub struct ClaudeBillingInputs {
    /// Status-line plan readings were seen.
    pub has_plan_readings: bool,
    /// Why requests go through an API key / provider, if they do.
    pub api_reason: Option<&'static str>,
    pub account: Option<ClaudeAccount>,
}

#[must_use]
pub fn claude_billing(i: &ClaudeBillingInputs) -> BillingInfo {
    let plan = i.account.as_ref().and_then(|a| a.plan.clone());
    if i.has_plan_readings {
        return BillingInfo {
            mode: BillingMode::Subscription,
            plan,
            source: "plan limits reported by Claude Code".to_string(),
            credits_balance: None,
        };
    }
    if let Some(reason) = i.api_reason {
        return BillingInfo {
            mode: BillingMode::Api,
            plan: None,
            source: reason.to_string(),
            credits_balance: None,
        };
    }
    match &i.account {
        Some(a) if a.subscription => BillingInfo {
            mode: BillingMode::Subscription,
            plan,
            source: "claude.ai account cached by Claude Code".to_string(),
            credits_balance: None,
        },
        Some(_) => BillingInfo {
            mode: BillingMode::Unknown,
            plan,
            source: "claude.ai account without a subscription".to_string(),
            credits_balance: None,
        },
        None => BillingInfo::default(),
    }
}

/// Codex: from the newest `rate_limits` observation (if any) and whether
/// any Codex usage exists at all.
#[must_use]
pub fn codex_billing(latest: Option<&LimitObservation>, has_usage: bool) -> BillingInfo {
    match latest {
        Some(obs) if !obs.limits.is_empty() => BillingInfo {
            mode: BillingMode::Subscription,
            plan: obs.plan.clone(),
            source: "plan windows reported by Codex".to_string(),
            credits_balance: None,
        },
        Some(obs) if obs.has_credits == Some(true) => BillingInfo {
            mode: BillingMode::Credits,
            plan: obs.plan.clone(),
            source: "credits reported by Codex (no plan windows)".to_string(),
            credits_balance: None,
        },
        Some(obs) => BillingInfo {
            mode: if obs.plan.is_some() {
                BillingMode::Subscription
            } else {
                BillingMode::Unknown
            },
            plan: obs.plan.clone(),
            source: "plan reported by Codex, no windows yet".to_string(),
            credits_balance: None,
        },
        None if has_usage => BillingInfo {
            mode: BillingMode::Api,
            plan: None,
            source: "no plan data in Codex rollouts (API key)".to_string(),
            credits_balance: None,
        },
        None => BillingInfo::default(),
    }
}

#[must_use]
pub fn opencode_billing() -> BillingInfo {
    BillingInfo {
        mode: BillingMode::Unknown,
        plan: None,
        source: "cost recorded per provider by OpenCode".to_string(),
        credits_balance: None,
    }
}

/// Read and parse `~/.claude.json`'s account, `None` on any failure.
#[must_use]
pub fn read_claude_account(path: &Path) -> Option<ClaudeAccount> {
    std::fs::read(path)
        .ok()
        .and_then(|raw| parse_claude_account(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::types::ProviderLimit;

    /// Shape of a real `~/.claude.json` (values replaced; PII fields present
    /// to prove they are ignored).
    const CLAUDE_JSON: &str = r#"{"numStartups":5,"cachedGrowthBookFeatures":{"a":1},
      "oauthAccount":{"accountUuid":"u","emailAddress":"x@example.com","organizationUuid":"o",
      "hasExtraUsageEnabled":false,"billingType":"stripe_subscription","displayName":"X",
      "planDisplayName":"Ultra","organizationRole":"admin","organizationType":"claude_max",
      "organizationRateLimitTier":"default_claude_max_20x","userRateLimitTier":null},
      "projects":{}}"#;

    #[test]
    fn reads_the_plan_from_claude_json() {
        let a = parse_claude_account(CLAUDE_JSON.as_bytes()).unwrap();
        assert!(a.subscription);
        assert_eq!(a.plan.as_deref(), Some("Max 20x"));
        let pro = r#"{"oauthAccount":{"billingType":"stripe_subscription","organizationType":"claude_pro"}}"#;
        assert_eq!(
            parse_claude_account(pro.as_bytes())
                .unwrap()
                .plan
                .as_deref(),
            Some("Pro")
        );
        assert!(parse_claude_account(b"{}").is_none());
        assert!(parse_claude_account(b"not json").is_none());
    }

    #[test]
    fn settings_api_key_detection() {
        let key = br#"{"env":{"ANTHROPIC_API_KEY":"sk-ant-x"}}"#;
        assert!(claude_settings_api_reason(key).is_some());
        let helper = br#"{"apiKeyHelper":"~/bin/key.sh"}"#;
        assert!(claude_settings_api_reason(helper).is_some());
        let bedrock = br#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#;
        assert!(
            claude_settings_api_reason(bedrock)
                .unwrap()
                .contains("third-party")
        );
        let none = br#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"0","OTHER":"1"},"model":"opus"}"#;
        assert!(claude_settings_api_reason(none).is_none());
    }

    #[test]
    fn claude_precedence() {
        let sub = ClaudeAccount {
            subscription: true,
            plan: Some("Max 20x".into()),
        };
        // Readings beat everything.
        let b = claude_billing(&ClaudeBillingInputs {
            has_plan_readings: true,
            api_reason: Some("x"),
            account: Some(sub.clone()),
        });
        assert_eq!(b.mode, BillingMode::Subscription);
        // An API key beats a cached account.
        let b = claude_billing(&ClaudeBillingInputs {
            has_plan_readings: false,
            api_reason: Some("API key in Claude Code settings"),
            account: Some(sub.clone()),
        });
        assert_eq!(b.mode, BillingMode::Api);
        let b = claude_billing(&ClaudeBillingInputs {
            account: Some(sub),
            ..ClaudeBillingInputs::default()
        });
        assert_eq!(b.mode, BillingMode::Subscription);
        assert_eq!(b.plan.as_deref(), Some("Max 20x"));
        assert_eq!(
            claude_billing(&ClaudeBillingInputs::default()).mode,
            BillingMode::Unknown
        );
    }

    #[test]
    fn codex_modes() {
        let window = ProviderLimit {
            label: "5h".into(),
            kind: "primary".into(),
            used_percent: Some(10.0),
            resets_at_ms: None,
            window_minutes: Some(300),
            reached: false,
            observed_at_ms: 0,
        };
        let plus = LimitObservation {
            limits: vec![window],
            plan: Some("plus".into()),
            ..LimitObservation::default()
        };
        assert_eq!(
            codex_billing(Some(&plus), true).mode,
            BillingMode::Subscription
        );
        // This machine: a business workspace with credits and null windows.
        let business = LimitObservation {
            plan: Some("business".into()),
            has_credits: Some(true),
            ..LimitObservation::default()
        };
        let b = codex_billing(Some(&business), true);
        assert_eq!(b.mode, BillingMode::Credits);
        assert_eq!(b.plan.as_deref(), Some("business"));
        assert_eq!(codex_billing(None, true).mode, BillingMode::Api);
        assert_eq!(codex_billing(None, false).mode, BillingMode::Unknown);
    }
}
