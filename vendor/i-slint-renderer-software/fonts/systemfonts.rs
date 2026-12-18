// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use core::cell::RefCell;

use alloc::boxed::Box;
use alloc::rc::Rc;
use std::collections::HashMap;

use i_slint_common::sharedfontique::{self, HashedBlob, fontique};
use i_slint_core::lengths::ScaleFactor;

use super::super::PhysicalLength;
use super::vectorfont::VectorFont;

struct CachedFont {
    glyph_source: Rc<GlyphSource>,
}

i_slint_core::thread_local! {
    // Glyph sources cached and indexed by fontique blob id (unique incremental) and true type collection index
    static FONT_SOURCES: RefCell<HashMap<(HashedBlob, u32), CachedFont>> = Default::default();
}

pub fn get_or_create_glyph_source_from_blob_and_index(
    blob: &fontique::Blob<u8>,
    index: u32,
) -> Rc<GlyphSource> {
    FONT_SOURCES.with(|font_cache| {
        font_cache
            .borrow_mut()
            .entry((blob.clone().into(), index))
            .or_insert_with(move || CachedFont {
                glyph_source: GlyphSource::new(blob.clone(), index).into(),
            })
            .glyph_source
            .clone()
    })
}

fn get_or_create_glyph_source(font: &fontique::QueryFont) -> Rc<GlyphSource> {
    get_or_create_glyph_source_from_blob_and_index(&font.blob, font.index)
}

pub fn match_font(
    request: &super::FontRequest,
    scale_factor: super::ScaleFactor,
) -> Option<VectorFont> {
    if request.family.is_some() {
        let requested_pixel_size: PhysicalLength =
            (request.pixel_size.unwrap_or(super::DEFAULT_FONT_SIZE).cast() * scale_factor).cast();

        if let Some(font) = request.query_fontique() {
            let glyph_source = get_or_create_glyph_source(&font);
            Some(VectorFont::new(font, glyph_source, requested_pixel_size))
        } else {
            None
        }
    } else {
        None
    }
}

pub fn fallbackfont(font_request: &super::FontRequest, scale_factor: ScaleFactor) -> VectorFont {
    let requested_pixel_size: PhysicalLength =
        (font_request.pixel_size.unwrap_or(super::DEFAULT_FONT_SIZE).cast() * scale_factor).cast();

    let font = font_request.query_fontique().unwrap();
    let glyph_source = get_or_create_glyph_source(&font);
    VectorFont::new(font, glyph_source, requested_pixel_size)
}

pub fn register_font_from_memory(data: &'static [u8]) -> Result<(), Box<dyn std::error::Error>> {
    sharedfontique::get_collection().register_fonts(data.to_vec().into(), None);
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
pub fn register_font_from_path(path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let requested_path = path.canonicalize().unwrap_or_else(|_| path.into());
    let contents = std::fs::read(requested_path)?;
    sharedfontique::get_collection().register_fonts(contents.into(), None);
    Ok(())
}

// FDR Flow: hold only the original shared font bytes and mapping metadata.
// The existing 1 MiB vector glyph cache limits the number of retained bitmaps.
use swash::{CacheKey, FontRef, proxy::CharmapProxy, scale::{Render, ScaleContext, Source}};

pub struct GlyphSource {
    blob: fontique::Blob<u8>,
    offset: u32,
    key: CacheKey,
    cmap: CharmapProxy,
    has_han: bool,
}

std::thread_local! {
    static SCALER: RefCell<ScaleContext> = RefCell::new(ScaleContext::new());
}

impl GlyphSource {
    fn new(blob: fontique::Blob<u8>, index: u32) -> Self {
        let font = FontRef::from_index(blob.data(), index as usize).expect("invalid font collection");
        let cmap = CharmapProxy::from_font(&font);
        let (offset, key) = (font.offset, font.key);
        let has_han = cmap.materialize(&font).map('中') != 0;
        Self {blob, offset, key, cmap, has_han}
    }
    fn font(&self) -> FontRef<'_> {
        FontRef { data: self.blob.data(), offset: self.offset, key: self.key }
    }
    pub fn lookup_glyph_index(&self, ch: char) -> u16 {
        self.cmap.materialize(&self.font()).map(ch)
    }
    pub fn advance(&self, id: u16, size: f32) -> f32 {
        self.font().glyph_metrics(&[]).scale(size).advance_width(id)
    }
    pub fn render(&self, id: u16, size: f32) -> Option<swash::scale::image::Image> {
        SCALER.with(|s| {
            let mut s = s.borrow_mut();
            let mut scaler = s.builder(self.font()).size(size).hint(!self.has_han).build();
            Render::new(&[Source::Outline]).format(swash::zeno::Format::Alpha).render(&mut scaler, id)
        })
    }
}
