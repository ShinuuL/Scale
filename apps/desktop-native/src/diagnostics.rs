//! Diagnóstico de inicialização: log em arquivo e caixa de erro nativa.
//!
//! O release do Windows roda como `windows_subsystem = "windows"`: um panic ou
//! erro do eframe não abre console e o app parece "não abrir". Aqui registramos
//! cada etapa do startup e, na falha, mostramos uma mensagem visível.
//! Nunca registre token, e-mail ou qualquer segredo neste log.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::config;

/// Teto do log antes de girar para `startup.log.old`.
const MAX_LOG_BYTES: u64 = 64 * 1024;

fn rotated(path: &Path) -> PathBuf {
    let mut old = path.to_path_buf();
    old.set_extension("log.old");
    old
}

fn line(message: &str) -> String {
    format!(
        "{} {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        message
    )
}

/// Caminho do log, para incluir na mensagem de erro.
pub fn log_path() -> Option<PathBuf> {
    config::log_path()
}

/// Registra uma linha. Falha de IO é ignorada: log nunca impede o app de abrir.
pub fn log(message: &str) {
    let Some(path) = config::log_path() else {
        return;
    };
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_LOG_BYTES {
            let old = rotated(&path);
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&path, &old);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{}", line(message));
    }
}

/// Converte panics em linhas de log, mantendo o hook padrão.
pub fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("panic");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "local desconhecido".to_string());
        log(&format!("PANIC em {location}: {message}"));
        original(info);
    }));
}

/// Mostra o erro e encerra. No Windows usa `MessageBoxW` (user32) direto,
/// sem dependência nova, porque a janela do eframe pode nem ter sido criada.
pub fn fatal(message: &str) -> ! {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                parent: *mut std::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                kind: u32,
            ) -> i32;
        }

        let wide = |text: &str| -> Vec<u16> {
            OsStr::new(text)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let text = wide(message);
        let caption = wide("Scale - erro ao abrir");
        unsafe {
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x10);
        }
    }
    #[cfg(not(windows))]
    eprintln!("{message}");

    std::process::exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_log_keeps_name_and_changes_extension() {
        let rotated = rotated(Path::new("C:/temp/startup.log"));
        assert_eq!(rotated.to_string_lossy(), "C:/temp/startup.log.old");
    }

    #[test]
    fn log_line_keeps_message() {
        assert!(line("iniciando Scale").ends_with("iniciando Scale"));
    }
}
