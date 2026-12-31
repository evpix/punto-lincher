//! Punto Lincher — фоновая утилита смены раскладки выделенного текста.
//!
//! Возможности:
//!  * работает как демон в фоне (двойной fork);
//!  * tray-иконка с кнопкой «Выключить» (ksni / StatusNotifierItem);
//!  * полноценный X.org (X11) через x11rb: XKB, XTEST, XSelection;
//!  * смена раскладки выделенного текста по Win+Z в любой программе;
//!  * мгновенный отказ от активного grab'а после хоткея — встроенные
//!    редакторы Qt/GTK (инлайн-переименование в Krusader, делегаты
//!    QAbstractItemView и т.п.) не закрываются, замена происходит;
//!  * терминальные эмуляторы (Konsole/xterm/GNOME Terminal/…):
//!    выделение заменяется Backspace×N вместо Delete.

mod tray;
mod translate;
mod x11;

use std::io::Write;
use std::time::Duration;

use notify_rust::Notification;
use x11rb::connection::Connection;

use x11::X11Ctx;

/// Задержка перед чтением выделения после отпускания модификаторов.
const INITIAL_DELAY: Duration = Duration::from_millis(200);
/// Защита от автоповтора Win+Z: не чаще, чем раз в 400 мс.
const HOTKEY_DEBOUNCE: Duration = Duration::from_millis(400);
/// Максимум Backspace-ов за один раз в терминале (защита от гигантских
/// выделений: readline всё равно не удалит больше текущей строки ввода).
const MAX_BACKSPACES: usize = 4096;
/// Таймаут уведомления, мс.
const NOTIFY_TIMEOUT: u32 = 3000;

/// Лог в файл (демон не пишет в терминал).
pub fn log_line(msg: &str) {
    use std::fs::OpenOptions;
    let path = std::env::var("PUNTO_LINCHER_LOG").unwrap_or_else(|_| {
        format!("/tmp/punto-lincher-{}.log", std::process::id())
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {msg}", chrono_now());
    }
}

fn chrono_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "?".into())
}

/// Классический двойной fork() — отвязаться от терминала.
fn daemonize() -> std::io::Result<()> {
    // 1-й fork
    match unsafe { libc::fork() } {
        -1 => return Err(std::io::Error::last_os_error()),
        0 => {} // дочерний — продолжаем
        _ => std::process::exit(0), // родитель — выходим
    }

    // новая сессия (setsid)
    if unsafe { libc::setsid() } == -1 {
        return Err(std::io::Error::last_os_error());
    }

    // 2-й fork — чтобы session leader не мог получить tty
    match unsafe { libc::fork() } {
        -1 => return Err(std::io::Error::last_os_error()),
        0 => {}
        _ => std::process::exit(0),
    }

    // рабочая директория — корень, чтобы не держать смонтированные ФС
    std::env::set_current_dir("/")?;
    // umask
    unsafe { libc::umask(0o022) };
    // закрыть std-потоки
    unsafe {
        libc::close(0);
        libc::close(1);
        libc::close(2);
    }
    Ok(())
}

fn notify(icon: &str, summary: &str, body: &str) {
    let mut n = Notification::new();
    n.summary(summary)
        .body(body)
        .icon(icon)
        .timeout(notify_rust::Timeout::Milliseconds(NOTIFY_TIMEOUT));
    if let Err(e) = n.show() {
        log_line(&format!("уведомление не показано: {e}"));
    }
}

/// Имя иконки для трея: «punto-lincher», если install.sh уже положил
/// punto-lincher.png в $HOME/.local/share/icons/ (freedesktop-путь
/// ~/.local/share/icons/IconName.png — иконка-name без расширения),
/// иначе None → tray-иконка останется стандартной «input-keyboard».
fn tray_icon_name() -> Option<String> {
    let path = std::env::var("HOME").ok().map(|h| {
        h.trim_end_matches('/')
            .to_string()
            + "/.local/share/icons/punto-lincher.png"
    });
    match path {
        Some(p) if std::path::Path::new(&p).is_file() => Some("punto-lincher".to_string()),
        _ => {
            log_line("tray: ~/.local/share/icons/punto-lincher.png не найден — иконка из темы «input-keyboard»");
            None
        }
    }
}

/// Одна итерация «смены раскладки выделенного текста».
///
/// `in_terminal` — фокус в терминальном эмуляторе: там выделение нельзя
/// «заменить» клавишей Delete (pty/readline не знают про выделение),
/// вместо этого удаляем столько же символов Backspace-ами перед курсором.
fn switch_selected(ctx: &X11Ctx, in_terminal: bool) {
    // sleep 0.2 (INITIAL_DELAY) — дать X «устаканиться» после хоткея
    std::thread::sleep(INITIAL_DELAY);

    // release_modifiers — отпустить Shift/Ctrl/Alt/Super/CapsLock
    if let Err(e) = ctx.release_modifiers() {
        log_line(&format!("release_modifiers: {e}"));
    }

    if in_terminal {
        // В терминале мы намеренно держали активный grab всё INITIAL_DELAY
        // (фокус-мерцание терминалу не страшно, а grab экранирует
        // автоповторы хоткея от readline). Теперь снимаем его и глушим
        // автоповтор Z, чтобы повторы не напечатались в терминале.
        if let Err(e) = ctx.ungrab_keyboard() {
            log_line(&format!("ungrab_keyboard: {e}"));
        }
        if let Err(e) = ctx.release_key_z() {
            log_line(&format!("release_key_z: {e}"));
        }
    }

    // взять PRIMARY-выделение
    let selected = match ctx.read_primary() {
        Ok(Some(t)) if !t.is_empty() => t,
        Ok(_) => {
            notify(
                "dialog-warning",
                "Смена раскладки",
                "Текст не выделен",
            );
            return;
        }
        Err(e) => {
            log_line(&format!("read_primary: {e}"));
            return;
        }
    };

    let char_count = selected.chars().count();

    // Транслитерация
    let (converted, direction) = translate::convert(&selected);

    if in_terminal {
        // Терминал: удалить char_count символов ПЕРЕД курсором
        // (выделение обычно — хвост текущего ввода) и ввести новый текст.
        let n = char_count.min(MAX_BACKSPACES);
        if let Err(e) = ctx.press_backspaces(n) {
            log_line(&format!("press_backspaces: {e}"));
        }
    } else {
        // GUI: удалить выделенный текст (Delete с очисткой модификаторов)
        if let Err(e) = ctx.press_delete() {
            log_line(&format!("press_delete: {e}"));
        }
    }
    std::thread::sleep(Duration::from_millis(50));

    // Вводим текст посимвольно с правильной группой Xkb
    let typed = ctx
        .type_text(&converted)
        .unwrap_or_else(|e| {
            log_line(&format!("type_text: {e}"));
            0
        });
    let _ = typed;

    // показать уведомление об успехе
    notify(
        "dialog-information",
        "✓ Раскладка исправлена",
        &format!("<b>{}</b> ({} симв.)", direction.as_str(), char_count),
    );
}

fn main() {
    // Аргументы: --foreground / -f — не демонизироваться (для отладки)
    let args: Vec<String> = std::env::args().collect();
    let foreground = args.iter().any(|a| a == "--foreground" || a == "-f");

    // защита от второго экземпляра: lock-файл
    let lock_path = "/tmp/punto-lincher.lock";
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(f) => {
            use std::io::Write as _;
            let mut f = f;
            let _ = writeln!(f, "{}", std::process::id());
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!("Punto Lincher уже запущен ({lock_path}); для принудительного запуска удалите файл.");
            eprintln!("  rm {lock_path} && punto-lincher");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("не удалось создать {lock_path}: {e}");
            std::process::exit(1);
        }
    }

    if !foreground {
        if let Err(e) = daemonize() {
            eprintln!("daemonize: {e}");
            std::process::exit(1);
        }
    }

    log_line("старт: инициализация X11…");
    let ctx = match X11Ctx::connect() {
        Ok(c) => c,
        Err(e) => {
            log_line(&format!("X11: {e} — выход"));
            // в фоне нет терминала, выведем через libnotify, если можно
            let _ = Notification::new()
                .summary("Punto Lincher")
                .body(&format!("Ошибка X11: {e}"))
                .icon("dialog-error")
                .show();
            std::fs::remove_file(lock_path).ok();
            std::process::exit(1);
        }
    };

    // Захват Win+Z
    if let Err(e) = ctx.grab_hotkey() {
        log_line(&format!("grab_hotkey: {e} — возможно, хоткей занят"));
    }

    // Tray-иконка
    use ksni::blocking::TrayMethods as _;
    let (tray_tx, tray_rx) = std::sync::mpsc::channel::<tray::TrayCmd>();
    let _tray_handle = {
        let service = tray::TrayService {
            tx: tray_tx,
            icon_name: tray_icon_name(),
        };
        match service.spawn() {
            Ok(h) => Some(h),
            Err(e) => {
                log_line(&format!("tray: {e} (иконки не будет — работаем дальше)"));
                None
            }
        }
    };

    log_line("запущен: ждём Win+Z …");

    // Основной цикл: события X11 (KeyPress от grab) + команды трея
    let conn = ctx.raw_conn();
    // момент последнего срабатывания хоткея (анти-автоповтор)
    let mut last_hotkey: Option<std::time::Instant> = None;
    loop {
        // 1) команды трея (неблокирующе)
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                tray::TrayCmd::Quit => {
                    log_line("трей: Выключить — завершаемся");
                    ctx.ungrab_hotkey().ok();
                    std::fs::remove_file(lock_path).ok();
                    std::process::exit(0);
                }
                tray::TrayCmd::Activate => {
                    log_line("трей: Activate — переключаем выделение");
                    let in_terminal = ctx.is_terminal_focused().unwrap_or(false);
                    switch_selected(&ctx, in_terminal);
                }
                tray::TrayCmd::About => {
                    notify(
                        "dialog-information",
                        "Punto Lincher",
                        "Смена раскладки выделенного текста по Win+Z.",
                    );
                }
            }
        }

        // 2) события X11 — KeyPress Z (grab перехватил Win+Z)
        match conn.poll_for_event() {
            Ok(Some(x11rb::protocol::Event::KeyPress(kp))) => {
                if kp.detail == ctx.key_z() {
                    let now = std::time::Instant::now();
                    let fresh = last_hotkey
                        .map_or(true, |t| now.duration_since(t) > HOTKEY_DEBOUNCE);
                    if fresh {
                        last_hotkey = Some(now);

                        // Где сейчас ввод: терминал или GUI-приложение?
                        let in_terminal = ctx.is_terminal_focused().unwrap_or_else(|e| {
                            log_line(&format!("is_terminal_focused: {e}"));
                            false
                        });

                        if !in_terminal {
                            // КРИТИЧНО для встроенных редакторов Qt/GTK (например,
                            // переименование в Krusader): пассивный grab при
                            // срабатывании создаёт активный grab, X отбирает
                            // фокус у приложения (FocusOut NotifyGrab), и если
                            // он висит дольше 100 мс — Qt доставляет потерю
                            // фокуса виджетам, редактор закрывается и замены
                            // не происходит. Снимаем grab НЕМЕДЛЕННО — тогда
                            // FocusIn(NotifyUngrab) успевает вернуться в
                            // пределах 100 мс (QXcbConnection::focusInDelay)
                            // и приложение ничего не замечает.
                            if let Err(e) = ctx.ungrab_keyboard() {
                                log_line(&format!("ungrab_keyboard: {e}"));
                            }
                            // погасить автоповтор Z, пока клавишу держат
                            let _ = ctx.release_key_z();
                        }
                        // В терминале, наоборот, держим grab до конца
                        // INITIAL_DELAY: терминалу FocusOut не страшен,
                        // а grab экранирует автоповторы хоткея от readline.

                        switch_selected(&ctx, in_terminal);

                        // выбросить из очереди автоповторы Z и прочие
                        // события, проглоченные grab'ом во время обработки
                        while conn.poll_for_event().ok().flatten().is_some() {}
                    }
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                // событий нет — подремлем, чтобы не грузить CPU.
                // Интервал короткий: KeyPress надо обработать мгновенно,
                // чтобы успеть снять grab в 100-мс окно Qt (см. выше).
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                log_line(&format!("ошибка чтения событий X11: {e} — выход"));
                std::fs::remove_file(lock_path).ok();
                std::process::exit(1);
            }
        }
    }
}
