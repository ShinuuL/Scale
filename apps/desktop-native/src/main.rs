//! Scale Desktop — app nativo Rust/egui.
//!
//! R1 (texto): comunidades, canais de texto em tempo real, convites, DMs e
//! login por e-mail/senha. A rede roda em tarefas tokio; a UI (eframe) recebe
//! os eventos por canal e nunca bloqueia.

// Release no Windows: sem janela de console atrás do app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod app;
mod config;
mod diagnostics;
mod icons;
mod net;
mod selftest;
mod state;
mod theme;
mod token_store;
mod ui;
mod updater;
mod util;

use std::time::Duration;

use eframe::egui;

use app::ScaleApp;
use state::Screen;

fn main() {
    diagnostics::install_panic_hook();
    diagnostics::log(&format!("iniciando Scale {}", env!("CARGO_PKG_VERSION")));

    // Validação sem janela: --selftest <origin>. Antes do runtime da UI para
    // não misturar os dois loops e para o relatório existir mesmo se a janela
    // falhar. Encerra com 0 (tudo ok), 1 (check falhou) ou 2 (argumento inválido).
    if let Some(pos) = std::env::args().position(|arg| arg == "--selftest") {
        let origin = std::env::args().nth(pos + 1).unwrap_or_default();
        match config::validate_origin(&origin) {
            Ok(origin) => {
                diagnostics::log(&format!("selftest contra {origin}"));
                let report = selftest::run_blocking(&origin);
                let passed = report.passed;
                let failed = report.failed;
                let path = report
                    .save()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "relatorio nao gravado".to_string());
                let summary = format!("selftest: {passed} ok / {failed} falhas; relatorio: {path}");
                diagnostics::log(&summary);
                println!("{summary}");
                std::process::exit(if failed == 0 { 0 } else { 1 });
            }
            Err(err) => {
                let message = format!(
                    "--selftest: {err}. Uso: scale-desktop.exe --selftest http://localhost:4100"
                );
                diagnostics::log(&message);
                eprintln!("{message}");
                std::process::exit(2);
            }
        }
    }

    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            diagnostics::log(&format!("falha ao criar runtime tokio: {err}"));
            diagnostics::fatal(&format!("Não foi possível iniciar o Scale.\n\n{err}"));
        }
    };
    diagnostics::log("runtime tokio pronta");
    let rt_handle = rt.handle().clone();

    let options = eframe::NativeOptions {
        // glow é mais compatível que o wgpu padrão do eframe 0.37 em máquinas
        // sem driver Vulkan/DX12 (o sintoma era "instala e não abre").
        renderer: eframe::Renderer::Glow,
        centered: true,
        viewport: egui::ViewportBuilder::default()
            .with_title("Scale")
            .with_app_id("br.com.codecoffee.scale")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([900.0, 540.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-512.png"))
                    .expect("icone embutido invalido"),
            ),
        ..Default::default()
    };

    diagnostics::log("abrindo janela com renderer glow");
    if let Err(err) = eframe::run_native(
        "Scale",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(theme::visuals());
            diagnostics::log("janela criada; montando app");
            let mut app = ScaleApp::new(cc, rt_handle);
            // Origin salva + token guardado: tenta restaurar a sessão.
            if app.screen == Screen::Login && app.token.is_some() {
                app.restore_session();
            }
            app.check_for_update();
            diagnostics::log("app montado");
            Ok(Box::new(app))
        }),
    ) {
        diagnostics::log(&format!("eframe falhou: {err}"));
        let log = diagnostics::log_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "log indisponível".to_string());
        diagnostics::fatal(&format!(
            "Não foi possível abrir a interface do Scale.\n\n{err}\n\nDetalhes em: {log}"
        ));
    }
    diagnostics::log("janela fechada");
}

impl eframe::App for ScaleApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Drena os canais (nunca bloqueia): socket primeiro, depois REST.
        while let Ok(event) = self.socket_rx.try_recv() {
            self.apply_socket_event(event, &ctx);
        }
        while let Ok(event) = self.events_rx.try_recv() {
            self.apply_ui_event(event, &ctx);
        }

        // friends:changed chegou por socket? Refaz o GET uma vez.
        let friends_dirty = self
            .main
            .as_ref()
            .map(|m| m.friends_dirty)
            .unwrap_or(false);
        if friends_dirty {
            self.load_friends();
        }

        self.render_update_banner(ui);

        match self.screen {
            Screen::Conectar => self.render_connect(ui),
            Screen::Login => self.render_login(ui),
            Screen::Principal => self.render_main(ui, &ctx),
        }

        // Redesenha periodicamente para relógio, reconexão e estados busy.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
