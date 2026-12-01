//! Validação automatizada do cliente nativo contra um servidor Scale.
//!
//! Modo sem janela: `scale-desktop.exe --selftest http://localhost:4100`.
//! Exercita as mesmas rotas usadas pela UI e grava `selftest.json` na pasta de
//! configuração. Nunca registra token, senha ou e-mail no relatório.

use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::AUTHORIZATION;
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};

use crate::api::client::{extract_token, Api};
use crate::api::types::{ChannelKind, ExpiresIn};
use crate::config;

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub origin: String,
    pub version: &'static str,
    pub passed: usize,
    pub failed: usize,
    pub checks: Vec<Check>,
}

impl Report {
    fn new(origin: &str) -> Self {
        Self {
            origin: origin.to_string(),
            version: env!("CARGO_PKG_VERSION"),
            passed: 0,
            failed: 0,
            checks: Vec::new(),
        }
    }

    fn ok(&mut self, name: &'static str) {
        self.passed += 1;
        self.checks.push(Check { name, ok: true, detail: "ok".to_string() });
    }

    fn fail(&mut self, name: &'static str, detail: String) {
        self.failed += 1;
        self.checks.push(Check { name, ok: false, detail });
    }

    /// Grava o relatório. Caminho devolvido para o chamador mostrar ao usuário.
    pub fn save(&self) -> Option<std::path::PathBuf> {
        let path = config::report_path()?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).ok()?;
        std::fs::write(&path, json).ok()?;
        Some(path)
    }
}

#[derive(Debug)]
struct Account {
    token: String,
    user_id: String,
    username: String,
    email: String,
    password: String,
}

fn handle(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    format!("{prefix}{:09}", nanos % 1_000_000_000)
}

async fn step<T, E, F, Fut>(report: &mut Report, name: &'static str, f: F) -> Option<T>
where
    E: std::fmt::Display,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    match f().await {
        Ok(value) => {
            report.ok(name);
            Some(value)
        }
        Err(err) => {
            report.fail(name, err.to_string());
            None
        }
    }
}

async fn register(
    client: &Client,
    origin: &str,
    email: &str,
    password: &str,
    name: &str,
    username: &str,
) -> Result<String, String> {
    let resp = client
        .post(format!("{origin}/api/auth/register"))
        .json(&json!({ "email": email, "password": password, "name": name, "username": username }))
        .send()
        .await
        .map_err(|e| format!("rede: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {body}"));
    }
    extract_token(&resp).ok_or_else(|| "cadastro sem cookie token".to_string())
}

async fn post_auth(
    client: &Client,
    origin: &str,
    token: &str,
    path: &str,
    body: Value,
) -> Result<Value, String> {
    let resp = client
        .post(format!("{origin}{path}"))
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("rede: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|e| format!("JSON: {e}"))
}

async fn run(origin: &str) -> Report {
    let mut report = Report::new(origin);
    let client = Client::new();
    let api = Api::new();

    let Some(()) = step(&mut report, "health", || api.health(origin)).await else {
        return report;
    };

    let stamp = handle("qa");
    let a = Account {
        username: format!("{stamp}a"),
        email: format!("{stamp}a@selftest.local"),
        password: "SenhaForte123!".to_string(),
        token: String::new(),
        user_id: String::new(),
    };
    let b = Account {
        username: format!("{stamp}b"),
        email: format!("{stamp}b@selftest.local"),
        password: "SenhaForte123!".to_string(),
        token: String::new(),
        user_id: String::new(),
    };

    let token_a = step(&mut report, "cadastro de A", || {
        register(&client, origin, &a.email, &a.password, "Validador A", &a.username)
    })
    .await;
    let token_b = step(&mut report, "cadastro de B", || {
        register(&client, origin, &b.email, &b.password, "Validador B", &b.username)
    })
    .await;
    // O cadastro devolve cookie, mas o login abaixo valida a senha de verdade.
    let (Some(_token_a), Some(_token_b)) = (token_a, token_b) else {
        return report;
    };

    let login_a = step(&mut report, "login com senha (A)", || {
        api.login(origin, &a.email, &a.password)
    })
    .await;
    let login_b = step(&mut report, "login com senha (B)", || {
        api.login(origin, &b.email, &b.password)
    })
    .await;
    let (Some((user_a, token_a)), Some((user_b, token_b))) = (login_a, login_b) else {
        return report;
    };

    let account_a = Account { token: token_a, user_id: user_a.id, ..a };
    let account_b = Account { token: token_b, user_id: user_b.id, ..b };

    let Some(me) = step(&mut report, "sessao atual (/api/auth/me)", || {
        api.me(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };
    if me.id == account_a.user_id {
        report.ok("identidade da sessao");
    } else {
        report.fail("identidade da sessao", "id divergente".to_string());
    }

    let Some(_refreshed) = step(&mut report, "renovacao de sessao", || {
        api.refresh(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };

    let Some(before) = step(&mut report, "lista de comunidades (antes)", || {
        api.communities(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };

    let community_name = format!("QA {stamp}");
    let Some(community) = step(&mut report, "criar comunidade", || {
        api.create_community(origin, &account_a.token, &community_name)
    })
    .await
    else {
        return report;
    };
    let Some(detail) = step(&mut report, "detalhe da comunidade", || {
        api.community_detail(origin, &account_a.token, &community.id)
    })
    .await
    else {
        return report;
    };
    if detail.community.id == community.id {
        report.ok("dono no detalhe");
    } else {
        report.fail("dono no detalhe", "id divergente".to_string());
    }
    let Some(after) = step(&mut report, "lista de comunidades (depois)", || {
        api.communities(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };
    if after.len() == before.len() + 1 {
        report.ok("comunidade aparece na lista");
    } else {
        report.fail("comunidade aparece na lista", format!("{} -> {}", before.len(), after.len()));
    }

    let Some(channel) = step(&mut report, "criar canal de texto", || {
        api.create_channel(origin, &account_a.token, &community.id, "geral", ChannelKind::Text)
    })
    .await
    else {
        return report;
    };
    let content = format!("mensagem de validacao {stamp}");
    let Some(sent) = step(&mut report, "enviar mensagem no canal", || {
        api.channel_send(origin, &account_a.token, &channel.id, &content)
    })
    .await
    else {
        return report;
    };
    let Some(history) = step(&mut report, "historico do canal", || {
        api.channel_messages(origin, &account_a.token, &channel.id, None, 20)
    })
    .await
    else {
        return report;
    };
    let (messages, _) = history.into_parts();
    if messages.iter().any(|m| m.id == sent.id && m.content == content) {
        report.ok("mensagem persistida");
    } else {
        report.fail("mensagem persistida", "nao encontrada no historico".to_string());
    }

    let Some(invite) = step(&mut report, "criar convite", || {
        api.create_invite(origin, &account_a.token, &community.id, ExpiresIn::OneHour)
    })
    .await
    else {
        return report;
    };
    let Some(preview) = step(&mut report, "visualizar convite (B)", || {
        api.preview_invite(origin, &account_b.token, &invite.code)
    })
    .await
    else {
        return report;
    };
    if preview.community.id == community.id && !preview.already_member {
        report.ok("convite aponta para a comunidade");
    } else {
        report.fail("convite aponta para a comunidade", "preview divergente".to_string());
    }
    let Some(accepted) = step(&mut report, "aceitar convite (B)", || {
        api.accept_invite(origin, &account_b.token, &invite.code)
    })
    .await
    else {
        return report;
    };
    if accepted.community_id == community.id {
        report.ok("entrada na comunidade");
    } else {
        report.fail("entrada na comunidade", "id divergente".to_string());
    }
    let Some(detail_b) = step(&mut report, "membros vistos por B", || {
        api.community_detail(origin, &account_b.token, &community.id)
    })
    .await
    else {
        return report;
    };
    if detail_b.members.iter().any(|m| m.user_id == account_b.user_id) {
        report.ok("B aparece como membro");
    } else {
        report.fail("B aparece como membro", "ausente".to_string());
    }

    let Some(_request) = step(&mut report, "pedido de amizade (A para B)", || {
        post_auth(
            &client,
            origin,
            &account_a.token,
            "/api/friends/requests",
            json!({ "username": account_b.username }),
        )
    })
    .await
    else {
        return report;
    };
    // O POST responde só `{ status: "PENDING" }`; o id vem em `outgoing`.
    let Some(outgoing) = step(&mut report, "pedido aparece como pendente (A)", || {
        api.friends(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };
    let request_id = outgoing
        .outgoing
        .iter()
        .find(|r| r.user.id == account_b.user_id)
        .map(|r| r.id.clone())
        .unwrap_or_default();
    if request_id.is_empty() {
        report.fail("id do pedido", "pedido ausente em outgoing".to_string());
        return report;
    }
    report.ok("id do pedido");
    let accept_path = format!("/api/friends/requests/{request_id}/accept");
    let Some(_accepted_request) = step(&mut report, "aceitar amizade (B)", || {
        post_auth(&client, origin, &account_b.token, &accept_path, json!({}))
    })
    .await
    else {
        return report;
    };
    let Some(friends) = step(&mut report, "lista de amigos (A)", || {
        api.friends(origin, &account_a.token)
    })
    .await
    else {
        return report;
    };
    if friends.friends.iter().any(|f| f.id == account_b.user_id) {
        report.ok("amizade efetiva");
    } else {
        report.fail("amizade efetiva", "B ausente".to_string());
    }

    let Some(dm) = step(&mut report, "enviar DM (A para B)", || {
        api.dm_send(origin, &account_a.token, &account_b.user_id, &content)
    })
    .await
    else {
        return report;
    };
    let Some(dm_history) = step(&mut report, "historico de DM (B)", || {
        api.dm_history(origin, &account_b.token, &account_a.user_id, None)
    })
    .await
    else {
        return report;
    };
    if dm_history.iter().any(|m| m.id == dm.id && m.content == content) {
        report.ok("DM persistida");
    } else {
        report.fail("DM persistida", "nao encontrada".to_string());
    }

    let Some(()) = step(&mut report, "sair da comunidade (B)", || {
        api.leave_community(origin, &account_b.token, &community.id)
    })
    .await
    else {
        return report;
    };
    report
}

/// Executa sem abrir janela e devolve o relatório.
pub fn run_blocking(origin: &str) -> Report {
    let rt = tokio::runtime::Runtime::new().expect("falha ao criar runtime do selftest");
    rt.block_on(run(origin))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_is_valid_username_shape() {
        let value = handle("qa");
        assert!(value.len() >= 3 && value.len() <= 20);
        assert!(value.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
    }

    #[test]
    fn report_counts_checks() {
        let mut report = Report::new("http://localhost");
        report.ok("um");
        report.fail("dois", "motivo".to_string());
        assert_eq!((report.passed, report.failed), (1, 1));
        assert_eq!(report.checks.len(), 2);
    }
}
