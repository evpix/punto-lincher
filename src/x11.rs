//! X11-обёртка: горячая клавиша Win+Z, чтение PRIMARY-выделения
//! и ввод текста через XTEST с временным remap пустых keycode-ов.

use std::collections::HashMap;
use std::time::Duration;

use crate::log_line;

use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xkb::ConnectionExt as _;
use x11rb::protocol::xproto;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::protocol::xtest::ConnectionExt as _;

/// Keysym-ы нужных клавиш (стандартные значения X11).
mod syms {
    pub const Z: u32 = 0x007a; // 'z'
    pub const DELETE: u32 = 0xffff;
    pub const BACKSPACE: u32 = 0xff08;
    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CTRL_L: u32 = 0xffe3;
    pub const CTRL_R: u32 = 0xffe4;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;
    pub const CAPS_LOCK: u32 = 0xffe5;
}

/// Найденные по keysym keycode-ы служебных клавиш (динамически,
/// при подключении — keycode зависит от раскладки/модели клавиатуры).
struct Keys {
    z: u8,
    delete: u8,
    backspace: u8,
    shift_l: u8,
    shift_r: u8,
    ctrl_l: u8,
    ctrl_r: u8,
    alt_l: u8,
    alt_r: u8,
    super_l: u8,
    super_r: u8,
    caps: u8,
}

/// Поиск keycode по keysym через GetKeyboardMapping:
/// первый keycode, у которого keysym есть среди символов (любой группы).
fn find_keycode(conn: &impl Connection, target: u32) -> Result<u8> {
    let min = conn.setup().min_keycode;
    let max = conn.setup().max_keycode;
    let count = max - min + 1;
    let reply = conn.get_keyboard_mapping(min, count)?.reply()?;
    let per = usize::from(reply.keysyms_per_keycode.max(1));
    for (i, chunk) in reply.keysyms.chunks(per).enumerate() {
        if chunk.contains(&target) {
            return Ok(min + i as u8);
        }
    }
    Err(X11Error::Other(format!(
        "keycode для keysym {target:#x} не найден (нет такой клавиши?)"
    )))
}

pub struct X11Ctx {
    conn: x11rb::rust_connection::RustConnection,
    root: xproto::Window,
    /// атомы
    atoms: Atoms,
    /// скрытое окно-помощник для SelectionRequest
    win: xproto::Window,
    /// keycode-ы служебных клавиш (найдены по keysym динамически)
    keys: Keys,
}

struct Atoms {
    primary: u32,
    utf8_string: u32,
    wm_class: u32,
    net_active_window: u32,
}

#[derive(Debug)]
pub enum X11Error {
    Connect(String),
    Reply(ReplyError),
    Other(String),
}

impl std::fmt::Display for X11Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            X11Error::Connect(s) => write!(f, "не удалось подключиться к X-серверу: {s}"),
            X11Error::Reply(e) => write!(f, "ошибка X-протокола: {e}"),
            X11Error::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for X11Error {}

impl From<ReplyError> for X11Error {
    fn from(e: ReplyError) -> Self {
        X11Error::Reply(e)
    }
}

impl From<x11rb::errors::ReplyOrIdError> for X11Error {
    fn from(e: x11rb::errors::ReplyOrIdError) -> Self {
        X11Error::Other(e.to_string())
    }
}

impl From<x11rb::errors::ConnectionError> for X11Error {
    fn from(e: x11rb::errors::ConnectionError) -> Self {
        X11Error::Connect(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, X11Error>;

/// Известные классы терминальных эмуляторов (WM_CLASS, нижний регистр).
/// Дополнительно любой класс, содержащий «term», тоже считается терминалом
/// (xterm-256color, терминалы на VTE и т.п.); свой список можно добавить
/// через переменную окружения PUNTO_LINCHER_TERM_CLASSES="foo,bar".
const TERM_CLASSES: &[&str] = &[
    "konsole", "org.kde.konsole", "xterm", "uxterm", "gnome-terminal",
    "gnome-terminal-server", "kgx", "mate-terminal", "xfce4-terminal", "qterminal",
    "lxterminal", "terminator", "tilix", "alacritty", "kitty", "wezterm", "urxvt",
    "rxvt", "mrxvt", "mlterm", "st", "st-256color", "yakuake", "guake", "tilda",
    "sakura", "terminology", "termit", "roxterm", "deepin-terminal",
    "io.elementary.terminal", "pantheon-terminal", "hyper", "contour",
    "cool-retro-term", "termite", "kterm", "foot", "footclient", "rio",
];

/// Похоже ли «instance\0class\0» на терминальный эмулятор.
fn wm_class_is_terminal(wm_class: &str, extra: &[String]) -> bool {
    wm_class
        .split('\0')
        .filter(|s| !s.is_empty())
        .any(|part| {
            TERM_CLASSES.contains(&part)
                || part.contains("term")
                || extra.iter().any(|e| e == part)
        })
}

fn atom(conn: &impl Connection, name: &str) -> Result<u32> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

impl X11Ctx {
    pub fn connect() -> Result<Self> {
        let (conn, screen_num) =
            x11rb::connect(None).map_err(|e| X11Error::Connect(e.to_string()))?;
        let root = conn.setup().roots[screen_num].root;

        // --- Xkb init ---
        let xkbver = conn
            .xkb_use_extension(1, 1)?
            .reply()
            .map_err(|e| X11Error::Other(format!("XKB недоступен: {e}")))?;
        if xkbver.server_major == 0 {
            return Err(X11Error::Other("XKB-расширение не поддерживается".into()));
        }

        // --- скрытое окно 1×1 (InputOutput, не отображается) ---
        let win = conn.generate_id()?;
        conn.create_window(
            0, // depth=0 → CopyFromParent
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            xproto::WindowClass::INPUT_OUTPUT,
            conn.setup().roots[screen_num].root_visual,
            &xproto::CreateWindowAux::new()
                .event_mask(xproto::EventMask::STRUCTURE_NOTIFY)
                .override_redirect(1),
        )?
        .check()?;

        let atoms = Atoms {
            primary: atom(&conn, "PRIMARY")?,
            utf8_string: atom(&conn, "UTF8_STRING")?,
            wm_class: atom(&conn, "WM_CLASS")?,
            net_active_window: atom(&conn, "_NET_ACTIVE_WINDOW")?,
        };

        // keycode-ы служебных клавиш — динамически по keysym
        let keys = Keys {
            z: find_keycode(&conn, syms::Z)?,
            delete: find_keycode(&conn, syms::DELETE)?,
            backspace: find_keycode(&conn, syms::BACKSPACE)?,
            shift_l: find_keycode(&conn, syms::SHIFT_L)?,
            shift_r: find_keycode(&conn, syms::SHIFT_R)?,
            ctrl_l: find_keycode(&conn, syms::CTRL_L)?,
            ctrl_r: find_keycode(&conn, syms::CTRL_R)?,
            alt_l: find_keycode(&conn, syms::ALT_L)?,
            alt_r: find_keycode(&conn, syms::ALT_R)?,
            super_l: find_keycode(&conn, syms::SUPER_L)?,
            super_r: find_keycode(&conn, syms::SUPER_R)?,
            caps: find_keycode(&conn, syms::CAPS_LOCK)?,
        };

        Ok(Self {
            conn,
            root,
            atoms,
            win,
            keys,
        })
    }

    /// Ссылка на соединение (для poll_for_event в главном цикле).
    pub fn raw_conn(&self) -> &x11rb::rust_connection::RustConnection {
        &self.conn
    }

    /// keycode клавиши Z (для сверки detail в KeyPress).
    pub fn key_z(&self) -> u8 {
        self.keys.z
    }

    /// Захват Win+Z (Mod4 + Z) на корневом окне — со всеми
    /// вариациями NumLock/CapsLock, чтобы срабатывал всегда.
    pub fn grab_hotkey(&self) -> Result<()> {
        // ВАЖНО: AnyModifier нельзя смешивать с Mod4 (BadValue) и он
        // поглощает остальные — отдельные маски, каждая в своём grab_key.
        let masks: [xproto::ModMask; 4] = [
            xproto::ModMask::M4,                    // чистый Super
            xproto::ModMask::M2 | xproto::ModMask::M4,
            xproto::ModMask::LOCK | xproto::ModMask::M4,
            xproto::ModMask::M2 | xproto::ModMask::LOCK | xproto::ModMask::M4,
        ];
        let mut grabbed = 0;
        for m in masks {
            // отдельная маска не должна валить весь захват:
            // если уже занято (AccessLost/BadValue) — просто пропускаем
            if self
                .conn
                .grab_key(
                    true,
                    self.root,
                    m,
                    self.keys.z,
                    xproto::GrabMode::ASYNC,
                    xproto::GrabMode::ASYNC,
                )?
                .check()
                .is_err()
            {
                log_line(&format!("grab {:?} не удался (занят?) — пропускаем", m));
                continue;
            }
            grabbed += 1;
        }
        if grabbed == 0 {
            return Err(X11Error::Other(
                "не удалось захватить ни одну маску Win+Z (хоткей занят?)".into(),
            ));
        }
        Ok(())
    }

    /// Снять захват Win+Z.
    pub fn ungrab_hotkey(&self) -> Result<()> {
        for m in [
            xproto::ModMask::M4,
            xproto::ModMask::M2 | xproto::ModMask::M4,
            xproto::ModMask::LOCK | xproto::ModMask::M4,
            xproto::ModMask::M2 | xproto::ModMask::LOCK | xproto::ModMask::M4,
        ] {
            self.conn.ungrab_key(self.keys.z, self.root, m)?.check()?;
        }
        Ok(())
    }

    /// Немедленно снять активный захват клавиатуры (XUngrabKeyboard).
    ///
    /// Passive grab (grab_key) при срабатывании создаёт АКТИВНЫЙ grab:
    /// пока он висит, X считает фокусом окно-граббер (root), а сфокусированное
    /// приложение получает FocusOut(mode=NotifyGrab). Qt доставляет потерю
    /// фокуса виджетам, если FocusIn(NotifyUngrab) не вернулся за 100 мс
    /// (QXcbConnection::focusInDelay = 100) — из-за этого закрываются
    /// встроенные редакторы: инлайн-переименование в Krusader (редактор
    /// QAbstractItemView закрывается по FocusOut), поля в Qt/GTK.
    /// Снимаем grab мгновенно при получении KeyPress, чтобы фокус-мерцание
    /// уложилось в эти 100 мс и приложение ничего не заметило.
    pub fn ungrab_keyboard(&self) -> Result<()> {
        self.conn
            .ungrab_keyboard(x11rb::CURRENT_TIME)?
            .check()?;
        Ok(())
    }

    /// Отпустить клавишу Z (XTEST): гасит автоповтор, пока хоткей
    /// физически удерживают, чтобы повторы не ушли в приложение.
    pub fn release_key_z(&self) -> Result<()> {
        self.key_up(self.keys.z)
    }

    /// Окно, где сейчас идёт ввод: _NET_ACTIVE_WINDOW (ведёт WM),
    /// иначе GetInputFocus с подъёмом до окна, у которого есть WM_CLASS.
    fn focus_toplevel(&self) -> Result<Option<xproto::Window>> {
        // 1) EWMH-путь — надёжен и не зависит от нашего активного grab'а
        //    (во время grab'а GetInputFocus может вернуть окно-grab'а).
        let reply = self.conn.get_property(
            false,
            self.root,
            self.atoms.net_active_window,
            xproto::AtomEnum::ANY,
            0,
            1,
        )?;
        let reply = reply.reply()?;
        if reply.value_len > 0 && reply.value.len() >= 4 {
            let w = u32::from_le_bytes([reply.value[0], reply.value[1], reply.value[2], reply.value[3]]);
            if w > 1 {
                return Ok(Some(w));
            }
        }

        // 2) Fallback: текущий фокус ввода (WM нет / не EWMH)
        let focus = self.conn.get_input_focus()?.reply()?.focus;
        if focus <= 1 || focus == x11rb::NONE || focus == self.root {
            return Ok(None);
        }
        // подняться до клиента верхнего уровня (WM_CLASS есть только у toplevel)
        let mut cur = focus;
        for _ in 0..32 {
            let prop = self.conn.get_property(
                false,
                cur,
                self.atoms.wm_class,
                xproto::AtomEnum::ANY,
                0,
                512,
            )?;
            if prop.reply()?.value_len > 0 {
                return Ok(Some(cur));
            }
            let tree = self.conn.query_tree(cur)?.reply()?;
            if tree.parent == x11rb::NONE || tree.parent == tree.root {
                return Ok(None);
            }
            cur = tree.parent;
        }
        Ok(None)
    }

    /// WM_CLASS активного окна («instance\0class\0», нижний регистр),
    /// либо None, если окно/класс определить не удалось.
    pub fn active_window_class(&self) -> Result<Option<String>> {
        let Some(win) = self.focus_toplevel()? else {
            return Ok(None);
        };
        let prop = self.conn.get_property(
            false,
            win,
            self.atoms.wm_class,
            xproto::AtomEnum::ANY,
            0,
            512,
        )?;
        let reply = prop.reply()?;
        if reply.value_len == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&reply.value).to_lowercase()))
    }

    /// Похоже ли активное окно на терминальный эмулятор (по WM_CLASS)?
    /// В терминале выделение нельзя заменить клавишей Delete —
    /// readline/pty про выделение не знают, нужен Backspace×N.
    pub fn is_terminal_focused(&self) -> Result<bool> {
        let Some(class) = self.active_window_class()? else {
            return Ok(false);
        };
        let extra: Vec<String> = std::env::var("PUNTO_LINCHER_TERM_CLASSES")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        Ok(wm_class_is_terminal(&class, &extra))
    }

    /// Отпустить все модификаторы (Shift/Ctrl/Alt/Super/CapsLock).
    pub fn release_modifiers(&self) -> Result<()> {
        for kc in [
            self.keys.shift_l,
            self.keys.shift_r,
            self.keys.ctrl_l,
            self.keys.ctrl_r,
            self.keys.alt_l,
            self.keys.alt_r,
            self.keys.super_l,
            self.keys.super_r,
            self.keys.caps,
        ] {
            let _ = self.key_up(kc);
        }
        Ok(())
    }

    /// Синтезировать нажатие/отпускание клавиши через XTEST.
    fn fake_key(&self, kc: u8, press: bool) -> Result<()> {
        let evtype = if press {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.conn
            .xtest_fake_input(evtype, kc, x11rb::CURRENT_TIME, 0, 0, 0, 0)?
            .check()?;
        Ok(())
    }

    pub fn key_down(&self, kc: u8) -> Result<()> {
        self.fake_key(kc, true)
    }

    pub fn key_up(&self, kc: u8) -> Result<()> {
        self.fake_key(kc, false)
    }

    /// Нажать Delete (удаление выделенного текста).
    pub fn press_delete(&self) -> Result<()> {
        self.release_modifiers()?;
        self.key_down(self.keys.delete)?;
        self.key_up(self.keys.delete)
    }

    /// Нажать Backspace n раз — удаление выделенного текста в терминале.
    ///
    /// Терминал получает ввод через pty и не знает про выделение:
    /// Delete уйдёт readline как «удалить символ под курсором», и новый
    /// текст допечатается ПОВЕРХ старого. Вместо этого удаляем n символов
    /// перед курсором (n = длина выделения; подразумевается, что выделен
    /// «хвост» текущего ввода — типичный случай исправления только что
    /// набранного слова) и затем вводим перекодированный текст.
    pub fn press_backspaces(&self, times: usize) -> Result<()> {
        self.release_modifiers()?;
        for _ in 0..times {
            self.key_down(self.keys.backspace)?;
            self.key_up(self.keys.backspace)?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// Ввести текст посимвольно через XTEST по схеме REMAP (как xdotool):
    /// 1) находим ПОЛНОСТЬЮ ПУСТЫЕ keycode-ы (все keysym-ы нулевые);
    /// 2) на каждый назначаем ОДИН keysym нужного символа (по одному
    ///    запросу ChangeKeyboardMapping с keysyms_per_keycode=1 и
    ///    точкой синхронизации после — как XSync у xdotool);
    /// 3) вводим нажатиями;
    /// 4) возвращаем ключи в «пустое» состояние ({0}).
    ///
    /// ВАЖНО (почему прежние варианты ломались на реальном Xorg):
    /// - переназначать можно только ПУСТЫЕ keycode-ы: у клавиш, входящих
    ///   в XKB-раскладку, стоит explicit-флаг, и core-запись не доходит
    ///   до приложений (GTK/Qt резолвили старые символы — «печатались
    ///   цифры»);
    /// - keysym кириллицы = 0x01000000|codepoint (unicode-нотация X11,
    ///   XKeysymToString(0x43f)=None — «сырой» codepoint невалиден);
    /// - символ повторно используем уже назначенную клавишу (запоминаем
    ///   keycode на символ).
    /// Возвращает число введённых символов.
    pub fn type_text(&self, text: &str) -> Result<usize> {
        if text.is_empty() {
            return Ok(0);
        }
        let min = self.conn.setup().min_keycode;
        let max = self.conn.setup().max_keycode;

        // --- 1) полная core-таблица: ищем ПУСТЫЕ keycode-ы ---
        let orig = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)?
            .reply()?;
        let per = usize::from(orig.keysyms_per_keycode.max(1));
        let empty_kcs: Vec<u8> = orig
            .keysyms
            .chunks(per)
            .enumerate()
            .filter(|(_, chunk)| chunk.iter().all(|&s| s == 0))
            .map(|(i, _)| min + i as u8)
            .collect();
        if empty_kcs.is_empty() {
            log_line("type_text: на сервере нет ни одного пустого keycode — ввод невозможен");
            return Ok(0);
        }

        // --- 2) уникальные символы → пустые keycode-ы ---
        // keysym в unicode-нотации: 0x01000000|cp для cp >= 0x100
        // (cp < 0x100 — латиница/знаки — уже валидные keysym-ы как есть)
        let keysym_of = |ch: char| -> u32 {
            let cp = u32::from(ch);
            if cp >= 0x100 { 0x0100_0000 | cp } else { cp }
        };
        let chars: Vec<char> = text.chars().collect();
        let mut bind: HashMap<char, u8> = HashMap::new();
        let mut victims: Vec<u8> = Vec::new();
        let mut skipped = 0usize;
        let mut free = empty_kcs.into_iter();
        for &ch in chars.iter() {
            if bind.contains_key(&ch) {
                continue; // уже назначена клавиша для этого символа
            }
            match free.next() {
                Some(kc) => {
                    bind.insert(ch, kc);
                    victims.push(kc);
                    // назначить символ и СИНХРОНИЗИРОВАТЬСЯ с сервером
                    // (check() = round-trip, аналог XSync у xdotool)
                    let syms = [keysym_of(ch)];
                    let res = self
                        .conn
                        .change_keyboard_mapping(1, kc, 1, &syms)
                        .map_err(X11Error::from)
                        .and_then(|c| c.check().map_err(|e| X11Error::Other(e.to_string())));
                    if let Err(e) = res {
                        log_line(&format!("type_text: ChangeKeyboardMapping kc={kc:#x}: {e}"));
                        bind.remove(&ch);
                        victims.pop();
                        continue;
                    }
                }
                None => {
                    skipped += 1;
                    log_line(&format!("type_text: пустые keycode-ы кончились, символ {ch:?} пропущен"));
                }
            }
        }
        if bind.is_empty() {
            log_line("type_text: ни одному символу не назначена клавиша");
            return Ok(0);
        }

        // --- 3) вводим нажатиями по карте символ → keycode ---
        let mut typed = 0usize;
        for &ch in &chars {
            if let Some(&kc) = bind.get(&ch) {
                self.key_down(kc)?;
                self.key_up(kc)?;
                typed += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        // --- 4) вернуть ключам «пустое» состояние и синхронизироваться ---
        for &kc in &victims {
            let zero = [0u32];
            let res = self
                .conn
                .change_keyboard_mapping(1, kc, 1, &zero)
                .map_err(X11Error::from)
                .and_then(|c| c.check().map_err(|e| X11Error::Other(e.to_string())));
            if let Err(e) = res {
                log_line(&format!("type_text: откат kc={kc:#x}: {e}"));
            }
        }
        if skipped > 0 {
            log_line(&format!("type_text: пропущено символов: {skipped}"));
        }
        Ok(typed)
    }

    /// Прочитать выделенный текст (PRIMARY selection): запрос
    /// ConvertSelection на скрытое окно, ожидание SelectionNotify,
    /// чтение свойства. Возвращает None, если выделения нет.
    pub fn read_primary(&self) -> Result<Option<String>> {
        let owner = self.conn.get_selection_owner(self.atoms.primary)?.reply()?;
        if owner.owner == x11rb::NONE {
            return Ok(None);
        }
        if owner.owner == self.win {
            return Ok(None);
        }

        // запрос преобразования в UTF8_STRING
        self.conn.convert_selection(
            self.win,
            self.atoms.primary,
            self.atoms.utf8_string,
            self.atoms.primary, // свойство-приёмник на нашем окне
            x11rb::CURRENT_TIME,
        )?;
        self.conn.flush()?;

        // ждём SelectionNotify (до 300 мс)
        let start = std::time::Instant::now();
        loop {
            // ВАЖНО: poll_for_event не блокирует; при PostEvent/MapNotify
            // события могут сыпаться потоком — таймаут считаем всегда
            match self.conn.poll_for_event()? {
                Some(x11rb::protocol::Event::SelectionNotify(ev))
                    if ev.requestor == self.win =>
                {
                    if ev.property == x11rb::NONE {
                        return Ok(None);
                    }
                    break;
                }
                Some(_) => {
                    if start.elapsed() > Duration::from_millis(300) {
                        break;
                    }
                    continue;
                }
                None => {
                    if start.elapsed() > Duration::from_millis(300) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }

        // читаем свойство (с удалением — окно одноразовое для запроса)
        let reply = self.conn.get_property(
            true,
            self.win,
            self.atoms.primary,
            self.atoms.utf8_string,
            0,
            1_000_000,
        )?;
        let reply = reply.reply()?;
        if reply.value_len == 0 {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&reply.value).trim().to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    /// Keysym кириллицы ДОЛЖЕН быть в unicode-нотации 0x01000000|cp
    /// (XKeysymToString(0x043f)=None — «сырой» codepoint невалиден,
    /// приложения его не резолвят — печатались «?»/цифры).
    #[test]
    fn keysym_unicode_notation() {
        let f = |ch: char| {
            let cp = u32::from(ch);
            if cp >= 0x100 { 0x0100_0000 | cp } else { cp }
        };
        assert_eq!(f('п'), 0x0100_043F);
        assert_eq!(f('я'), 0x0100_044F);
        assert_eq!(f('a'), 0x61); // латиница < 0x100 — как есть
        assert_eq!(f('!'), 0x21);
    }

    #[test]
    fn terminal_class_detect() {
        use super::wm_class_is_terminal;
        let no_extra: Vec<String> = Vec::new();
        // терминалы: точные имена, «term»-подобные, instance+class
        assert!(wm_class_is_terminal("konsole\0org.kde.konsole\0", &no_extra));
        assert!(wm_class_is_terminal("xterm\0xterm\0", &no_extra));
        assert!(wm_class_is_terminal("gnome-terminal\0gnome-terminal-server\0", &no_extra));
        assert!(wm_class_is_terminal("alacritty\0alacritty\0", &no_extra));
        assert!(wm_class_is_terminal("kitty\0kitty\0", &no_extra));
        assert!(wm_class_is_terminal("urxvt\0urxvt\0", &no_extra));
        assert!(wm_class_is_terminal("yakuake\0yakuake\0", &no_extra));
        assert!(wm_class_is_terminal("st-256color\0st\0", &no_extra));
        assert!(wm_class_is_terminal("xterm\0xterm-256color\0", &no_extra));
        // НЕ терминалы
        assert!(!wm_class_is_terminal("krusader\0krusader\0", &no_extra));
        assert!(!wm_class_is_terminal("dolphin\0dolphin\0", &no_extra));
        assert!(!wm_class_is_terminal("firefox\0firefox\0", &no_extra));
        assert!(!wm_class_is_terminal("code\0code\0", &no_extra));
        assert!(!wm_class_is_terminal("\0\0", &no_extra));
        // дополнительный список из окружения
        let extra = vec!["my-cool-shell".to_string()];
        assert!(wm_class_is_terminal("my-cool-shell\0my-cool-shell\0", &extra));
        assert!(!wm_class_is_terminal("my-cool-shell\0my-cool-shell\0", &no_extra));
    }
}

