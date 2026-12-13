// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::vec::Vec;
use udin_memory::heap::HEAP_PAGE_SIZE;
use udin_terminal::bitmap_font::{
    glyph, glyph_pixels, CELL_HEIGHT, CELL_WIDTH, GLYPH_HEIGHT, GLYPH_WIDTH,
};
use udin_terminal::{DirtyRect, DirtyRegion, TextBuffer};
use udin_ubp::FramebufferInfo;

const MAX_COLUMNS: usize = 256;
const MAX_ROWS: usize = 96;
const MAX_HISTORY_LINES: usize = 256;
const BACKGROUND: (u8, u8, u8) = (10, 17, 31);
const FOREGROUND: (u8, u8, u8) = (220, 229, 241);
const HEADER: (u8, u8, u8) = (20, 34, 55);
const ACCENT: (u8, u8, u8) = (48, 210, 190);
const ANSI_COLORS: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (170, 0, 0),
    (0, 170, 0),
    (170, 85, 0),
    (0, 0, 170),
    (170, 0, 170),
    (0, 170, 170),
    (170, 170, 170),
    (85, 85, 85),
    (255, 85, 85),
    (85, 255, 85),
    (255, 255, 85),
    (85, 85, 255),
    (255, 85, 255),
    (85, 255, 255),
    (255, 255, 255),
];

static mut CONSOLE_BUFFER: TextBuffer<MAX_COLUMNS, MAX_ROWS, MAX_HISTORY_LINES> = TextBuffer::new();
static mut TEXT_CONSOLE: Option<TextConsole> = None;
static mut SHADOW_FRAMEBUFFER: Option<ShadowFramebuffer> = None;

struct ShadowFramebuffer {
    info: FramebufferInfo,
    frames: Vec<u64>,
    dirty: DirtyRegion,
}

struct Renderer {
    info: FramebufferInfo,
}

impl Renderer {
    fn new(info: FramebufferInfo) -> Result<Self, &'static str> {
        if !info.is_valid() || !info.is_present() {
            return Err("invalid framebuffer metadata");
        }
        let virtual_base = crate::memory::paging::physical_to_virtual(info.base)
            .ok_or("framebuffer base is outside the HHDM")?;
        if virtual_base % core::mem::align_of::<u32>() as u64 != 0
            || virtual_base.checked_add(info.size).is_none()
        {
            return Err("framebuffer range is not safely addressable");
        }
        let shadow = unsafe { &*core::ptr::addr_of!(SHADOW_FRAMEBUFFER) };
        if shadow.as_ref().is_none_or(|shadow| shadow.info != info) {
            return Err("shadow framebuffer is unavailable or mismatched");
        }
        Ok(Self { info })
    }

    fn fill_rect(
        &self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        color: (u8, u8, u8),
    ) -> Result<(), &'static str> {
        let Some(pixel) = self.info.encode_rgb(color.0, color.1, color.2) else {
            return Err("unsupported framebuffer pixel format");
        };
        let right = x.saturating_add(width).min(self.info.width);
        let bottom = y.saturating_add(height).min(self.info.height);
        if x >= right || y >= bottom {
            return Ok(());
        }

        let shadow = unsafe { &mut *core::ptr::addr_of_mut!(SHADOW_FRAMEBUFFER) };
        let Some(shadow) = shadow.as_mut() else {
            return Err("shadow framebuffer is not initialized");
        };
        shadow.dirty.include(x, y, right - x, bottom - y);

        for row in y..bottom {
            let row_start = self
                .info
                .pixel_offset(x, row)
                .ok_or("framebuffer row is outside its buffer")?;
            for column in x..right {
                let offset = row_start
                    .checked_add(u64::from(column - x) * 4)
                    .ok_or("framebuffer pixel offset overflow")?;
                let offset_end = offset
                    .checked_add(4)
                    .ok_or("framebuffer pixel offset overflow")?;
                if offset_end > self.info.size {
                    return Err("framebuffer pixel exceeds its buffer");
                }
                shadow_write_pixel(shadow, offset, pixel)?;
            }
        }
        Ok(())
    }

    fn draw_text(
        &self,
        x: u32,
        y: u32,
        scale: u32,
        text: &str,
        color: (u8, u8, u8),
    ) -> Result<(), &'static str> {
        let character_step = scale
            .checked_mul(CELL_WIDTH)
            .ok_or("framebuffer text scale overflow")?;
        for (index, character) in text.bytes().enumerate() {
            let index = u32::try_from(index).map_err(|_| "framebuffer text is too long")?;
            let origin_x = x
                .checked_add(
                    index
                        .checked_mul(character_step)
                        .ok_or("framebuffer text position overflow")?,
                )
                .ok_or("framebuffer text position overflow")?;
            self.draw_glyph(origin_x, y, scale, character, color)?;
        }
        Ok(())
    }

    fn draw_glyph(
        &self,
        x: u32,
        y: u32,
        scale: u32,
        character: u8,
        color: (u8, u8, u8),
    ) -> Result<(), &'static str> {
        for (row, column) in glyph_pixels(glyph(character)) {
            let row = u32::try_from(row).map_err(|_| "invalid framebuffer glyph")?;
            let origin_y = y
                .checked_add(
                    row.checked_mul(scale)
                        .ok_or("framebuffer text position overflow")?,
                )
                .ok_or("framebuffer text position overflow")?;
            let pixel_x = x
                .checked_add(
                    column
                        .checked_mul(scale)
                        .ok_or("framebuffer text position overflow")?,
                )
                .ok_or("framebuffer text position overflow")?;
            self.fill_rect(pixel_x, origin_y, scale, scale, color)?;
        }
        Ok(())
    }
}

/// Allocates WB PMM backing for a shadow copy of the active framebuffer.
///
/// # Safety
/// The caller must initialize the heap and PMM first, run on the BSP before
/// concurrent console access, and preserve the framebuffer's existing MMIO
/// cache policy.
pub(crate) unsafe fn initialize_shadow(info: FramebufferInfo) -> Result<(), &'static str> {
    if !info.is_valid() || !info.is_present() {
        return Err("invalid framebuffer metadata for shadow allocation");
    }
    // SAFETY: The caller guarantees single-CPU initialization before the shadow
    // is published to the renderer.
    let shadow_slot = unsafe { &mut *core::ptr::addr_of_mut!(SHADOW_FRAMEBUFFER) };
    if shadow_slot.is_some() {
        return Err("shadow framebuffer initialized more than once");
    }
    let page_count_u64 = info
        .size
        .checked_add(HEAP_PAGE_SIZE as u64 - 1)
        .ok_or("shadow framebuffer size overflow")?
        / HEAP_PAGE_SIZE as u64;
    let page_count = usize::try_from(page_count_u64)
        .map_err(|_| "shadow framebuffer page count does not fit the target")?;
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(page_count)
        .map_err(|_| "shadow framebuffer metadata allocation failed")?;

    while frames.len() < page_count {
        // SAFETY: PMM is initialized and each allocated frame remains owned by
        // the shadow buffer until kernel shutdown.
        let Some(frame) = (unsafe { crate::memory::allocate_frame() }) else {
            release_shadow_frames(&mut frames)?;
            return Err("shadow framebuffer backing exhausted physical memory");
        };
        let Some(virtual_address) = crate::memory::paging::physical_to_virtual(frame) else {
            // SAFETY: This frame was just allocated and is not published.
            let frame_released = unsafe { crate::memory::free_frame(frame) }.is_ok();
            let prior_frames_released = release_shadow_frames(&mut frames).is_ok();
            if !frame_released || !prior_frames_released {
                return Err("shadow framebuffer frame rollback failed");
            }
            return Err("shadow framebuffer frame is outside the HHDM");
        };
        // SAFETY: The frame is PMM-owned RAM mapped by the WB HHDM alias and is
        // not visible to any renderer until initialized and published.
        unsafe { core::ptr::write_bytes(virtual_address as *mut u8, 0, HEAP_PAGE_SIZE) };
        frames.push(frame);
    }

    *shadow_slot = Some(ShadowFramebuffer {
        info,
        frames,
        dirty: DirtyRegion::new(info.width, info.height),
    });
    Ok(())
}

fn release_shadow_frames(frames: &mut Vec<u64>) -> Result<(), &'static str> {
    let mut failed = false;
    while let Some(frame) = frames.pop() {
        // SAFETY: Initialization rollback owns this frame, and the frame is not
        // exposed as a shadow buffer.
        if unsafe { crate::memory::free_frame(frame) }.is_err() {
            failed = true;
        }
    }
    if failed {
        Err("shadow framebuffer frame rollback failed")
    } else {
        Ok(())
    }
}

fn shadow_write_pixel(
    shadow: &ShadowFramebuffer,
    byte_offset: u64,
    pixel: u32,
) -> Result<(), &'static str> {
    if byte_offset
        .checked_add(4)
        .is_none_or(|end| end > shadow.info.size)
    {
        return Err("shadow framebuffer pixel exceeds its buffer");
    }
    let offset = usize::try_from(byte_offset)
        .map_err(|_| "shadow framebuffer pixel offset does not fit the target")?;
    let frame_index = offset / HEAP_PAGE_SIZE;
    let frame_offset = offset % HEAP_PAGE_SIZE;
    let frame = *shadow
        .frames
        .get(frame_index)
        .ok_or("shadow framebuffer page index is out of bounds")?;
    let virtual_address = crate::memory::paging::physical_to_virtual(frame)
        .ok_or("shadow framebuffer frame is outside the HHDM")?;
    // SAFETY: The shadow frame is PMM-owned, WB-mapped RAM, and this four-byte
    // pixel lies fully within that backing page.
    unsafe {
        core::ptr::write(
            (virtual_address as *mut u8).add(frame_offset).cast::<u32>(),
            pixel,
        )
    };
    Ok(())
}

fn shadow_read_u32(shadow: &ShadowFramebuffer, byte_offset: usize) -> Result<u32, &'static str> {
    let frame_index = byte_offset / HEAP_PAGE_SIZE;
    let frame_offset = byte_offset % HEAP_PAGE_SIZE;
    let frame = *shadow
        .frames
        .get(frame_index)
        .ok_or("shadow framebuffer page index is out of bounds")?;
    let virtual_address = crate::memory::paging::physical_to_virtual(frame)
        .ok_or("shadow framebuffer frame is outside the HHDM")?;
    // SAFETY: Flush computes pixel-aligned offsets within validated framebuffer
    // rows, and each 32-bit pixel remains in a single backing page.
    Ok(unsafe {
        core::ptr::read(
            (virtual_address as *const u8)
                .add(frame_offset)
                .cast::<u32>(),
        )
    })
}

fn shadow_read_u64(shadow: &ShadowFramebuffer, byte_offset: usize) -> Result<u64, &'static str> {
    let frame_index = byte_offset / HEAP_PAGE_SIZE;
    let frame_offset = byte_offset % HEAP_PAGE_SIZE;
    if frame_offset > HEAP_PAGE_SIZE - core::mem::size_of::<u64>() {
        return Err("shadow framebuffer wide read crosses a backing page");
    }
    let frame = *shadow
        .frames
        .get(frame_index)
        .ok_or("shadow framebuffer page index is out of bounds")?;
    let virtual_address = crate::memory::paging::physical_to_virtual(frame)
        .ok_or("shadow framebuffer frame is outside the HHDM")?;
    // SAFETY: Destination writes are eight-byte aligned, which also aligns this
    // source offset; the complete word lies within the mapped backing page.
    Ok(unsafe {
        core::ptr::read(
            (virtual_address as *const u8)
                .add(frame_offset)
                .cast::<u64>(),
        )
    })
}

fn flush_dirty_rect(
    shadow: &ShadowFramebuffer,
    framebuffer_base: u64,
    rect: DirtyRect,
) -> Result<(), &'static str> {
    for y in rect.min_y..rect.max_y {
        let start = usize::try_from(
            shadow
                .info
                .pixel_offset(rect.min_x, y)
                .ok_or("dirty framebuffer row is outside its buffer")?,
        )
        .map_err(|_| "dirty framebuffer offset does not fit the target")?;
        let row_bytes = usize::try_from(rect.max_x - rect.min_x)
            .ok()
            .and_then(|pixels| pixels.checked_mul(core::mem::size_of::<u32>()))
            .ok_or("dirty framebuffer row size overflow")?;
        let mut offset = start;
        let end = offset
            .checked_add(row_bytes)
            .ok_or("dirty framebuffer range overflow")?;
        if end as u64 > shadow.info.size {
            return Err("dirty framebuffer range exceeds its buffer");
        }

        while offset < end && (framebuffer_base + offset as u64) & 7 != 0 {
            let pixel = shadow_read_u32(shadow, offset)?;
            // SAFETY: This aligned four-byte MMIO write is within the validated
            // dirty row and preserves the framebuffer's UC/WC mapping policy.
            unsafe {
                core::ptr::write_volatile((framebuffer_base + offset as u64) as *mut u32, pixel)
            };
            offset += core::mem::size_of::<u32>();
        }
        while offset + core::mem::size_of::<u64>() <= end {
            let pixels = shadow_read_u64(shadow, offset)?;
            // SAFETY: This naturally aligned eight-byte MMIO write is inside
            // the validated framebuffer row.
            unsafe {
                core::ptr::write_volatile((framebuffer_base + offset as u64) as *mut u64, pixels)
            };
            offset += core::mem::size_of::<u64>();
        }
        if offset < end {
            let pixel = shadow_read_u32(shadow, offset)?;
            // SAFETY: The final four-byte pixel is aligned and within the row.
            unsafe {
                core::ptr::write_volatile((framebuffer_base + offset as u64) as *mut u32, pixel)
            };
        }
    }
    Ok(())
}

/// Flushes the accumulated dirty rectangle to UC/WC framebuffer MMIO.
///
/// # Safety
/// Only the BSP console consumer may render or flush. Interrupt handlers and
/// APs must not access the shadow state or framebuffer.
pub(crate) unsafe fn flush_console() -> Result<(), &'static str> {
    // SAFETY: The caller guarantees a single console consumer.
    let shadow_slot = unsafe { &mut *core::ptr::addr_of_mut!(SHADOW_FRAMEBUFFER) };
    let Some(shadow) = shadow_slot.as_mut() else {
        return Err("shadow framebuffer is not initialized");
    };
    let Some(rect) = shadow.dirty.take() else {
        return Ok(());
    };
    let framebuffer_base = crate::memory::paging::physical_to_virtual(shadow.info.base)
        .ok_or("framebuffer base is outside the HHDM")?;

    let flags: u64;
    // SAFETY: Read the prior IF state and disable interrupts while extracting
    // the dirty region; interrupts are enabled for the potentially slow MMIO
    // copy, then the original IF state is restored.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
        core::arch::asm!("sti");
    }
    let flush_result = flush_dirty_rect(shadow, framebuffer_base, rect);
    // SAFETY: Restore the caller's maskable interrupt state after the flush.
    if flags & (1 << 9) == 0 {
        unsafe { core::arch::asm!("cli") };
    }
    if flush_result.is_err() {
        shadow.dirty.include(
            rect.min_x,
            rect.min_y,
            rect.max_x - rect.min_x,
            rect.max_y - rect.min_y,
        );
    }
    flush_result
}

struct TextConsole {
    renderer: Renderer,
    scale: u32,
    body_top: u32,
    cell_width: u32,
    cell_height: u32,
}

impl TextConsole {
    fn new(info: FramebufferInfo) -> Result<(Self, usize, usize), &'static str> {
        let renderer = Renderer::new(info)?;
        let mut scale = if info.width >= 960 && info.height >= 540 {
            2
        } else {
            1
        };
        loop {
            let cell_width = CELL_WIDTH * scale;
            let cell_height = CELL_HEIGHT * scale;
            let body_top = 18 * scale;
            let columns = info.width / cell_width;
            let rows = info.height.saturating_sub(body_top) / cell_height;
            if columns != 0
                && rows != 0
                && usize::try_from(columns).is_ok_and(|value| value <= MAX_COLUMNS)
                && usize::try_from(rows).is_ok_and(|value| value <= MAX_ROWS)
            {
                let columns = usize::try_from(columns)
                    .map_err(|_| "framebuffer console width does not fit the target")?;
                let rows = usize::try_from(rows)
                    .map_err(|_| "framebuffer console height does not fit the target")?;
                return Ok((
                    Self {
                        renderer,
                        scale,
                        body_top,
                        cell_width,
                        cell_height,
                    },
                    columns,
                    rows,
                ));
            }
            if scale == 8 {
                return Err("framebuffer dimensions exceed text console limits");
            }
            scale += 1;
        }
    }

    fn render_all(
        &self,
        buffer: &TextBuffer<MAX_COLUMNS, MAX_ROWS, MAX_HISTORY_LINES>,
    ) -> Result<(), &'static str> {
        self.draw_header(buffer.is_scrolled_back())?;
        self.draw_body(buffer)
    }

    fn draw_header(&self, scrolled_back: bool) -> Result<(), &'static str> {
        self.renderer
            .fill_rect(0, 0, self.renderer.info.width, self.body_top, HEADER)?;
        self.renderer.draw_text(
            3 * self.scale,
            3 * self.scale,
            self.scale,
            if scrolled_back {
                "UDIN OS / SCROLLBACK VIEW"
            } else {
                "UDIN OS / FRAMEBUFFER CONSOLE"
            },
            FOREGROUND,
        )?;
        self.renderer.fill_rect(
            0,
            self.body_top - self.scale,
            self.renderer.info.width,
            self.scale,
            ACCENT,
        )
    }

    fn draw_body(
        &self,
        buffer: &TextBuffer<MAX_COLUMNS, MAX_ROWS, MAX_HISTORY_LINES>,
    ) -> Result<(), &'static str> {
        let body_height = self.renderer.info.height.saturating_sub(self.body_top);
        self.renderer.fill_rect(
            0,
            self.body_top,
            self.renderer.info.width,
            body_height,
            BACKGROUND,
        )?;
        for row in 0..buffer.rows() {
            self.draw_row(buffer, row)?;
        }
        Ok(())
    }

    fn draw_row(
        &self,
        buffer: &TextBuffer<MAX_COLUMNS, MAX_ROWS, MAX_HISTORY_LINES>,
        row: usize,
    ) -> Result<(), &'static str> {
        if row >= buffer.rows() {
            return Err("framebuffer console row is out of bounds");
        }
        let row = u32::try_from(row).map_err(|_| "framebuffer console row is too large")?;
        let origin_y = self
            .body_top
            .checked_add(
                row.checked_mul(self.cell_height)
                    .ok_or("framebuffer console row offset overflow")?,
            )
            .ok_or("framebuffer console row offset overflow")?;
        self.renderer.fill_rect(
            0,
            origin_y,
            self.renderer.info.width,
            self.cell_height,
            BACKGROUND,
        )?;

        for column in 0..buffer.columns() {
            let character = buffer
                .cell(column, row as usize)
                .ok_or("framebuffer console cell is out of bounds")?;
            let style = buffer
                .cell_style(column, row as usize)
                .ok_or("framebuffer console style is out of bounds")?;
            let column =
                u32::try_from(column).map_err(|_| "framebuffer console column is too large")?;
            let origin_x = column
                .checked_mul(self.cell_width)
                .ok_or("framebuffer console column offset overflow")?;
            if let Some(background) = style.background {
                self.renderer.fill_rect(
                    origin_x,
                    origin_y,
                    self.cell_width,
                    self.cell_height,
                    ansi_color(background)?,
                )?;
            }
            let foreground = match style.foreground {
                Some(color) if style.bold && color < 8 => ansi_color(color + 8)?,
                Some(color) => ansi_color(color)?,
                None => FOREGROUND,
            };
            let glyph_y = origin_y
                .checked_add(self.scale)
                .ok_or("framebuffer glyph position overflow")?;
            self.renderer
                .draw_glyph(origin_x, glyph_y, self.scale, character, foreground)?;
        }

        if let Some((cursor_column, cursor_row)) = buffer.cursor() {
            if cursor_row != row as usize {
                return Ok(());
            }
            let cursor_column = u32::try_from(cursor_column)
                .map_err(|_| "framebuffer console cursor is too large")?;
            let origin_x = cursor_column
                .checked_mul(self.cell_width)
                .ok_or("framebuffer console cursor offset overflow")?;
            let origin_y = origin_y
                .checked_add((1 + GLYPH_HEIGHT as u32) * self.scale)
                .ok_or("framebuffer console cursor offset overflow")?;
            self.renderer.fill_rect(
                origin_x,
                origin_y,
                GLYPH_WIDTH * self.scale,
                self.scale,
                ACCENT,
            )?;
        }
        Ok(())
    }
}

/// Initializes the text console over the mapped GOP framebuffer.
///
/// # Safety
/// The caller must ensure the complete framebuffer range is mapped UC in the
/// HHDM and that interrupts are disabled so no concurrent access can occur.
pub(crate) unsafe fn initialize_text_console(info: FramebufferInfo) -> Result<(), &'static str> {
    let (console, columns, rows) = TextConsole::new(info)?;
    // SAFETY: The caller guarantees single-core initialization with interrupts disabled.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE_BUFFER) };
    if !buffer.resize(columns, rows) {
        return Err("framebuffer text console dimensions exceed its buffer");
    }
    buffer.write_str("\x1b[32mUdin OS console ready.\x1b[0m\n> ");
    console.render_all(buffer)?;
    // SAFETY: The caller guarantees single-core initialization with interrupts disabled.
    unsafe {
        core::ptr::addr_of_mut!(TEXT_CONSOLE).write(Some(console));
    }
    // SAFETY: Initialization runs on the BSP after interrupt setup. The only
    // framebuffer writer is this console, and the renderer is now published.
    unsafe { flush_console() }?;
    Ok(())
}

/// Echoes one translated keyboard byte to the active framebuffer console.
///
/// # Safety
/// The caller must disable interrupts and ensure this is the only console
/// consumer.
pub(crate) unsafe fn write_console_byte(byte: u8) -> Result<(), &'static str> {
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    unsafe { write_console_bytes(core::slice::from_ref(&byte)) }
}

/// Applies a burst of translated text to the console without flushing per byte.
///
/// # Safety
/// The caller must disable interrupts and ensure this is the only console
/// consumer.
pub(crate) unsafe fn write_console_bytes(bytes: &[u8]) -> Result<(), &'static str> {
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE_BUFFER) };
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let console_slot = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_CONSOLE) };
    let Some(console) = console_slot.as_mut() else {
        return Err("framebuffer text console is not initialized");
    };

    for byte in bytes {
        let old_cursor = buffer.cursor();
        let redraw_all = buffer.write_byte(*byte);
        let new_cursor = buffer.cursor();
        let result = if redraw_all {
            console.render_all(buffer)
        } else if let (Some((_, old_row)), Some((_, new_row))) = (old_cursor, new_cursor) {
            console.draw_row(buffer, old_row).and_then(|()| {
                if new_row == old_row {
                    Ok(())
                } else {
                    console.draw_row(buffer, new_row)
                }
            })
        } else {
            console.render_all(buffer)
        };
        if result.is_err() {
            *console_slot = None;
            return result;
        }
    }
    Ok(())
}

/// Clears the visible console and its scrollback history.
///
/// # Safety
/// The caller must disable interrupts and ensure this is the only console
/// consumer.
pub(crate) unsafe fn clear_console() -> Result<(), &'static str> {
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE_BUFFER) };
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let console_slot = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_CONSOLE) };
    let Some(console) = console_slot.as_mut() else {
        return Err("framebuffer text console is not initialized");
    };

    buffer.clear();
    let result = console.render_all(buffer);
    if result.is_err() {
        *console_slot = None;
    }
    result
}

/// Moves the framebuffer console by approximately half a page.
///
/// # Safety
/// The caller must disable interrupts and ensure this is the only console
/// consumer.
pub(crate) unsafe fn scroll_console(up: bool) -> Result<(), &'static str> {
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE_BUFFER) };
    // SAFETY: The caller guarantees exclusive access while interrupts are disabled.
    let console_slot = unsafe { &mut *core::ptr::addr_of_mut!(TEXT_CONSOLE) };
    let Some(console) = console_slot.as_mut() else {
        return Err("framebuffer text console is not initialized");
    };

    let amount = (buffer.rows() / 2).max(1);
    let changed = if up {
        buffer.scroll_up(amount)
    } else {
        buffer.scroll_down(amount)
    };
    if !changed {
        return Ok(());
    }

    let result = console.render_all(buffer);
    if result.is_err() {
        *console_slot = None;
    }
    result
}

/// Draws a static startup splash through the already-configured HHDM alias.
///
/// # Safety
/// The caller must ensure the full framebuffer range is mapped UC in the HHDM
/// and that no other CPU or interrupt handler accesses it concurrently.
pub(crate) unsafe fn render_boot_splash(info: FramebufferInfo) -> Result<(), &'static str> {
    let renderer = Renderer::new(info)?;
    let scale = (info.width / 160).min(info.height / 100).clamp(1, 8);
    let subtitle_scale = (scale / 2).max(1);
    let margin = (info.width / 12).min(96);
    let title_y = info.height / 5;
    let title_text_y = title_y.saturating_add(scale.saturating_mul(5));
    let subtitle_y = title_y.saturating_add(scale.saturating_mul(14));
    let status_y = subtitle_y.saturating_add(subtitle_scale.saturating_mul(9));
    let bar_y = status_y.saturating_add(subtitle_scale.saturating_mul(10));

    renderer.fill_rect(0, 0, info.width, info.height, (10, 17, 31))?;
    renderer.fill_rect(0, 0, info.width, 8, (48, 210, 190))?;
    renderer.fill_rect(margin, title_y, scale * 3, scale * 3, (48, 210, 190))?;
    renderer.fill_rect(
        margin + scale * 3,
        title_y,
        scale * 3,
        scale * 3,
        (65, 130, 240),
    )?;
    renderer.draw_text(margin, title_text_y, scale, "UDIN OS", (236, 242, 250))?;
    renderer.draw_text(
        margin,
        subtitle_y,
        subtitle_scale,
        "GRAPHICS READY",
        (48, 210, 190),
    )?;
    renderer.draw_text(
        margin,
        status_y,
        subtitle_scale,
        "GOP MODE ACTIVE",
        (170, 185, 205),
    )?;

    let bar_width = info.width.saturating_sub(margin.saturating_mul(2));
    let first_segment = bar_width / 3;
    let second_segment = bar_width / 3;
    renderer.fill_rect(margin, bar_y, first_segment, 8, (48, 210, 190))?;
    renderer.fill_rect(
        margin.saturating_add(first_segment),
        bar_y,
        second_segment,
        8,
        (65, 130, 240),
    )?;
    renderer.fill_rect(
        margin
            .saturating_add(first_segment)
            .saturating_add(second_segment),
        bar_y,
        bar_width.saturating_sub(first_segment.saturating_add(second_segment)),
        8,
        (105, 120, 150),
    )?;
    // SAFETY: Splash drawing is a single-CPU boot operation and the shadow
    // buffer is the only normal-memory rendering target.
    unsafe { flush_console() }?;
    Ok(())
}

fn ansi_color(index: u8) -> Result<(u8, u8, u8), &'static str> {
    ANSI_COLORS
        .get(usize::from(index))
        .copied()
        .ok_or("terminal ANSI color index is out of bounds")
}
