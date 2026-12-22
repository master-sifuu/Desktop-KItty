//! The menu shown when the cat is right-clicked. X11 has no native popup menus, so this is a
//! small one drawn with a server-side font. The submenu is listed inline under its heading.

use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::app::{Command, MenuEntry};

const BG: u32 = 0xF2F2F2;
const FG: u32 = 0x1C182C;
const GREY: u32 = 0x9A9A9A;
const HIGHLIGHT: u32 = 0xC4DCFF;
const PAD: i16 = 6;
const GUTTER: i16 = 18; // room for the check mark

struct Row {
    label: String,
    command: Option<Command>,
    checked: bool,
    greyed: bool,
    separator: bool,
    top: i16,
    height: i16,
}

fn rows(entries: &[MenuEntry], indent: &str, row_h: i16, out: &mut Vec<Row>) {
    for entry in entries {
        let top = out.last().map_or(PAD, |r| r.top + r.height);
        let mut row = Row {
            label: String::new(),
            command: None,
            checked: false,
            greyed: false,
            separator: false,
            top,
            height: row_h,
        };
        match entry {
            MenuEntry::Item { label, command, checked, enabled } => {
                row.label = format!("{indent}{label}");
                row.command = enabled.then_some(*command);
                row.checked = *checked == Some(true);
                row.greyed = !enabled;
                out.push(row);
            }
            MenuEntry::Submenu { label, items } => {
                row.label = format!("{indent}{label}:");
                out.push(row);
                rows(items, "    ", row_h, out);
            }
            MenuEntry::Separator => {
                row.separator = true;
                row.height = 7;
                out.push(row);
            }
        }
    }
}

pub struct Popup {
    pub window: Window,
    gc: Gcontext,
    font: Font,
    rows: Vec<Row>,
    width: u16,
    ascent: i16,
    hover: Option<usize>,
}

impl Popup {
    /// Open above the pointer (like the Windows menu), kept on screen, and grab the pointer so
    /// that a click anywhere else closes it.
    pub fn open(
        conn: &RustConnection,
        screen: &Screen,
        entries: &[MenuEntry],
        (x, y): (i32, i32),
    ) -> Result<Popup, String> {
        let popup = Popup::create(conn, screen, entries, (x, y)).map_err(|e| e.to_string())?;
        let events = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        let (none, now) = (x11rb::NONE, x11rb::CURRENT_TIME);
        let grab = conn
            .grab_pointer(false, popup.window, events, GrabMode::ASYNC, GrabMode::ASYNC, none, none, now)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if grab.status != GrabStatus::SUCCESS {
            // without the grab the menu could not be dismissed
            popup.close(conn).map_err(|e| e.to_string())?;
            return Err("another program is holding the pointer".into());
        }
        Ok(popup)
    }

    fn create(
        conn: &RustConnection,
        screen: &Screen,
        entries: &[MenuEntry],
        (x, y): (i32, i32),
    ) -> Result<Popup, ReplyOrIdError> {
        let font = conn.generate_id()?;
        // "fixed" is the one font every X server is expected to have
        conn.open_font(font, b"fixed")?.check()?;
        let info = conn.query_font(font)?.reply()?;
        let row_h = info.font_ascent + info.font_descent + 8;
        let char_w = info.max_bounds.character_width.max(1);

        let mut list = Vec::new();
        rows(entries, "", row_h, &mut list);
        let longest = list.iter().map(|r| r.label.len()).max().unwrap_or(0) as i16;
        let width = (longest * char_w + GUTTER + 3 * PAD) as u16;
        let height = (list.last().map_or(PAD, |r| r.top + r.height) + PAD) as u16;
        let clamp = |v: i32, len: u16, max: u16| v.min(max as i32 - len as i32).max(0) as i16;
        let left = clamp(x, width, screen.width_in_pixels);
        let top = clamp(y - height as i32, height, screen.height_in_pixels);

        let window = conn.generate_id()?;
        let aux = CreateWindowAux::new()
            .background_pixel(BG)
            .border_pixel(GREY)
            .override_redirect(1)
            .event_mask(EventMask::EXPOSURE);
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            left,
            top,
            width,
            height,
            1,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &aux,
        )?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new().font(font))?;
        conn.map_window(window)?;

        Ok(Popup { window, gc, font, rows: list, width, ascent: info.font_ascent, hover: None })
    }

    pub fn draw(&self, conn: &RustConnection) -> Result<(), ReplyOrIdError> {
        for (i, row) in self.rows.iter().enumerate() {
            let lit = self.hover == Some(i);
            let bg = if lit { HIGHLIGHT } else { BG };
            conn.change_gc(self.gc, &ChangeGCAux::new().foreground(bg))?;
            let area = Rectangle { x: 0, y: row.top, width: self.width, height: row.height as u16 };
            conn.poly_fill_rectangle(self.window, self.gc, &[area])?;
            let fg = if row.greyed || row.separator { GREY } else { FG };
            conn.change_gc(self.gc, &ChangeGCAux::new().foreground(fg).background(bg))?;
            if row.separator {
                let line = Rectangle { x: PAD, y: row.top + 3, width: self.width - 2 * PAD as u16, height: 1 };
                conn.poly_fill_rectangle(self.window, self.gc, &[line])?;
                continue;
            }
            if row.checked {
                let mark = Rectangle { x: PAD + 3, y: row.top + row.height / 2 - 3, width: 6, height: 6 };
                conn.poly_fill_rectangle(self.window, self.gc, &[mark])?;
            }
            let baseline = row.top + 4 + self.ascent;
            conn.image_text8(self.window, self.gc, PAD + GUTTER, baseline, row.label.as_bytes())?;
        }
        conn.sync()?;
        Ok(())
    }

    fn row_at(&self, x: i16, y: i16) -> Option<usize> {
        if x < 0 || x >= self.width as i16 {
            return None;
        }
        self.rows.iter().position(|r| r.command.is_some() && y >= r.top && y < r.top + r.height)
    }

    pub fn contains(&self, x: i16, y: i16) -> bool {
        let height = self.rows.last().map_or(0, |r| r.top + r.height) + PAD;
        x >= 0 && y >= 0 && x < self.width as i16 && y < height
    }

    pub fn motion(&mut self, conn: &RustConnection, x: i16, y: i16) -> Result<(), ReplyOrIdError> {
        let hover = self.row_at(x, y);
        if hover != self.hover {
            self.hover = hover;
            self.draw(conn)?;
        }
        Ok(())
    }

    pub fn command_at(&self, x: i16, y: i16) -> Option<Command> {
        self.row_at(x, y).and_then(|i| self.rows[i].command)
    }

    pub fn close(&self, conn: &RustConnection) -> Result<(), ReplyOrIdError> {
        conn.ungrab_pointer(x11rb::CURRENT_TIME)?;
        conn.free_gc(self.gc)?;
        conn.close_font(self.font)?;
        conn.destroy_window(self.window)?;
        conn.flush()?;
        Ok(())
    }
}
