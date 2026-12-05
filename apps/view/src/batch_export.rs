// SPDX-License-Identifier: GPL-3.0-only
//! Batch image export & contact-sheet layout planner for View (`apps/view`).
//!
//! Computes exact aspect-ratio-preserving output dimensions (`ResizePolicy`),
//! watermark anchor placement (`WatermarkAnchor`), template filename expansion
//! with collision detection (`BatchExportPlan`), multi-page contact-sheet grid
//! coordinates (`ContactSheetLayout`), and output byte-budget estimates.
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Errors produced during batch export or contact-sheet planning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchExportError {
    /// Source image width or height is zero.
    InvalidSourceDimensions,
    /// Resize policy contains zero dimensions or non-positive/non-finite scale.
    InvalidResizePolicy,
    /// Filename template is empty or contains unsafe path characters.
    InvalidTemplate,
    /// Two or more items expanded to the same filename (case-insensitive).
    DuplicateFilename(String),
    /// Contact-sheet layout parameters cannot fit at least one 1x1 image cell.
    InvalidLayout,
}

/// Output sizing strategy for batch image export.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResizePolicy {
    /// Fit inside `(max_width, max_height)` preserving aspect ratio.
    FitBox { max_width: u32, max_height: u32 },
    /// Fill `(width, height)` preserving aspect ratio via centered source crop.
    FillCrop { width: u32, height: u32 },
    /// Stretch/scale to exact `(width, height)`.
    Exact { width: u32, height: u32 },
    /// Uniform percentage scale (`100.0` = original size, `50.0` = half).
    Percent(f32),
}

/// Computed output dimensions and optional source-space crop `(x, y, w, h)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedDimensions {
    pub width: u32,
    pub height: u32,
    /// Centered crop rectangle in source pixel coordinates for `FillCrop`.
    pub source_crop: Option<(u32, u32, u32, u32)>,
}

/// Compute exact output dimensions for a source image under a `ResizePolicy`.
pub fn compute_output_dimensions(
    src_w: u32,
    src_h: u32,
    policy: ResizePolicy,
) -> Result<ResolvedDimensions, BatchExportError> {
    if src_w == 0 || src_h == 0 {
        return Err(BatchExportError::InvalidSourceDimensions);
    }

    match policy {
        ResizePolicy::FitBox {
            max_width,
            max_height,
        } => {
            if max_width == 0 || max_height == 0 {
                return Err(BatchExportError::InvalidResizePolicy);
            }
            // Compare src_w / src_h against max_width / max_height using u64 cross-multiplication
            let lhs = (src_w as u64) * (max_height as u64);
            let rhs = (max_width as u64) * (src_h as u64);
            let (w, h) = if lhs >= rhs {
                // Width-limited
                let scaled_h = (((src_h as u64) * (max_width as u64) + (src_w as u64) / 2)
                    / (src_w as u64))
                    .clamp(1, max_height as u64) as u32;
                (max_width, scaled_h)
            } else {
                // Height-limited
                let scaled_w = (((src_w as u64) * (max_height as u64) + (src_h as u64) / 2)
                    / (src_h as u64))
                    .clamp(1, max_width as u64) as u32;
                (scaled_w, max_height)
            };
            Ok(ResolvedDimensions {
                width: w,
                height: h,
                source_crop: None,
            })
        }
        ResizePolicy::FillCrop { width, height } => {
            if width == 0 || height == 0 {
                return Err(BatchExportError::InvalidResizePolicy);
            }
            // Determine maximal centered source crop matching target aspect ratio width:height
            let lhs = (src_w as u64) * (height as u64);
            let rhs = (width as u64) * (src_h as u64);
            let (crop_w, crop_h) = if lhs > rhs {
                // Source is wider than target -> crop width
                let cw = (((src_h as u64) * (width as u64) + (height as u64) / 2) / (height as u64))
                    .clamp(1, src_w as u64) as u32;
                (cw, src_h)
            } else if lhs < rhs {
                // Source is taller than target -> crop height
                let ch = (((src_w as u64) * (height as u64) + (width as u64) / 2) / (width as u64))
                    .clamp(1, src_h as u64) as u32;
                (src_w, ch)
            } else {
                (src_w, src_h)
            };
            let crop_x = (src_w - crop_w) / 2;
            let crop_y = (src_h - crop_h) / 2;
            Ok(ResolvedDimensions {
                width,
                height,
                source_crop: Some((crop_x, crop_y, crop_w, crop_h)),
            })
        }
        ResizePolicy::Exact { width, height } => {
            if width == 0 || height == 0 {
                return Err(BatchExportError::InvalidResizePolicy);
            }
            Ok(ResolvedDimensions {
                width,
                height,
                source_crop: None,
            })
        }
        ResizePolicy::Percent(pct) => {
            if !pct.is_finite() || pct <= 0.0 {
                return Err(BatchExportError::InvalidResizePolicy);
            }
            let scale = (pct as f64) / 100.0;
            let w = ((src_w as f64) * scale + 0.5) as u64;
            let h = ((src_h as f64) * scale + 0.5) as u64;
            Ok(ResolvedDimensions {
                width: w.clamp(1, u32::MAX as u64) as u32,
                height: h.clamp(1, u32::MAX as u64) as u32,
                source_crop: None,
            })
        }
    }
}

/// 9-point anchor for placing a watermark overlay on an exported image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatermarkAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

/// Watermark overlay geometry specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatermarkSpec {
    pub anchor: WatermarkAnchor,
    pub width: u32,
    pub height: u32,
    pub margin: u32,
}

impl WatermarkAnchor {
    /// Compute top-left `(x, y)` coordinates for a `mark_w x mark_h` watermark
    /// inside a `canvas_w x canvas_h` output image with `margin` pixels of inset.
    pub fn position(
        self,
        canvas_w: u32,
        canvas_h: u32,
        mark_w: u32,
        mark_h: u32,
        margin: u32,
    ) -> (u32, u32) {
        let max_x = canvas_w.saturating_sub(mark_w);
        let max_y = canvas_h.saturating_sub(mark_h);
        let x = match self {
            Self::TopLeft | Self::CenterLeft | Self::BottomLeft => margin.min(max_x),
            Self::TopCenter | Self::Center | Self::BottomCenter => max_x / 2,
            Self::TopRight | Self::CenterRight | Self::BottomRight => max_x.saturating_sub(margin),
        };
        let y = match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => margin.min(max_y),
            Self::CenterLeft | Self::Center | Self::CenterRight => max_y / 2,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => {
                max_y.saturating_sub(margin)
            }
        };
        (x, y)
    }
}

/// Target encoded image format for batch export and byte-budget estimation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg { quality: u8 },
    Png,
    WebP { quality: u8 },
    Bmp,
}

impl ExportFormat {
    /// Canonical lowercase file extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Jpeg { .. } => "jpg",
            Self::Png => "png",
            Self::WebP { .. } => "webp",
            Self::Bmp => "bmp",
        }
    }

    /// Conservative estimated encoded byte size for a `width x height` image.
    /// Uses deterministic photographic compression ratios + container header overhead.
    pub fn estimate_bytes(self, width: u32, height: u32) -> u64 {
        let pixels = (width as u64).saturating_mul(height as u64);
        match self {
            Self::Bmp => 54 + pixels.saturating_mul(4),
            Self::Png => {
                // Typical lossless RGBA/RGB photographic PNG (~1.8 bytes/pixel) + headers
                1024 + (pixels.saturating_mul(18) + 9) / 10
            }
            Self::Jpeg { quality } => {
                let q = quality.clamp(1, 100) as u64;
                // Bits per pixel scales roughly from ~0.35 bpp (q=1) to ~3.2 bpp (q=100)
                // bytes/px * 100 = 4 + (q * q * 36) / 10000
                let bytes_per_100px = 4 + (q * q * 36) / 10000;
                1024 + (pixels.saturating_mul(bytes_per_100px) + 99) / 100
            }
            Self::WebP { quality } => {
                let q = quality.clamp(1, 100) as u64;
                // WebP averages ~75% of equivalent JPEG byte budget
                let bytes_per_100px = 3 + (q * q * 27) / 10000;
                512 + (pixels.saturating_mul(bytes_per_100px) + 99) / 100
            }
        }
    }
}

/// Input image descriptor for a batch export job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchExportItem {
    /// Base filename stem (without directory or extension).
    pub stem: String,
    pub width: u32,
    pub height: u32,
}

/// Resolved per-item export plan entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedExportItem {
    pub source_index: usize,
    pub filename: String,
    pub output_width: u32,
    pub output_height: u32,
    pub source_crop: Option<(u32, u32, u32, u32)>,
    pub watermark_pos: Option<(u32, u32)>,
    pub estimated_bytes: u64,
}

/// Validated batch export plan with unique filenames and byte-budget accounting.
#[derive(Clone, Debug, PartialEq)]
pub struct BatchExportPlan {
    pub items: Vec<PlannedExportItem>,
    pub total_estimated_bytes: u64,
    pub format: ExportFormat,
    pub resize: ResizePolicy,
    pub watermark: Option<WatermarkSpec>,
}

fn validate_template(template: &str) -> Result<(), BatchExportError> {
    if template.is_empty()
        || template.contains('/')
        || template.contains('\\')
        || template.contains("..")
    {
        return Err(BatchExportError::InvalidTemplate);
    }
    Ok(())
}

/// Expand a filename template for a single batch item.
/// Supported placeholders: `{name}`, `{index}`, `{index:03}`, `{index:04}`, `{w}`, `{h}`, `{ext}`.
pub fn render_filename_template(
    template: &str,
    stem: &str,
    one_based_index: usize,
    width: u32,
    height: u32,
    ext: &str,
) -> Result<String, BatchExportError> {
    validate_template(template)?;
    if stem.contains('/') || stem.contains('\\') || stem.contains("..") {
        return Err(BatchExportError::InvalidTemplate);
    }
    let idx = format!("{}", one_based_index);
    let idx3 = format!("{:03}", one_based_index);
    let idx4 = format!("{:04}", one_based_index);
    let w_str = format!("{}", width);
    let h_str = format!("{}", height);

    let out = template
        .replace("{name}", stem)
        .replace("{index:03}", &idx3)
        .replace("{index:04}", &idx4)
        .replace("{index}", &idx)
        .replace("{w}", &w_str)
        .replace("{h}", &h_str)
        .replace("{ext}", ext);

    if out.is_empty() {
        return Err(BatchExportError::InvalidTemplate);
    }
    Ok(out)
}

impl BatchExportPlan {
    /// Plan a batch export job, computing exact dimensions, validating filename
    /// template uniqueness across all items, placing optional watermarks, and
    /// summing the estimated output byte budget.
    pub fn build(
        items: &[BatchExportItem],
        template: &str,
        resize: ResizePolicy,
        format: ExportFormat,
        watermark: Option<WatermarkSpec>,
    ) -> Result<Self, BatchExportError> {
        validate_template(template)?;

        let mut planned = Vec::with_capacity(items.len());
        let mut seen_lower: BTreeSet<String> = BTreeSet::new();
        let mut total_bytes: u64 = 0;

        for (i, item) in items.iter().enumerate() {
            let dims = compute_output_dimensions(item.width, item.height, resize)?;
            let filename = render_filename_template(
                template,
                &item.stem,
                i + 1,
                dims.width,
                dims.height,
                format.extension(),
            )?;
            let lower = filename.to_ascii_lowercase();
            if !seen_lower.insert(lower) {
                return Err(BatchExportError::DuplicateFilename(filename));
            }
            let watermark_pos = watermark
                .map(|wm| wm.anchor.position(dims.width, dims.height, wm.width, wm.height, wm.margin));
            let est = format.estimate_bytes(dims.width, dims.height);
            total_bytes = total_bytes.saturating_add(est);

            planned.push(PlannedExportItem {
                source_index: i,
                filename,
                output_width: dims.width,
                output_height: dims.height,
                source_crop: dims.source_crop,
                watermark_pos,
                estimated_bytes: est,
            });
        }

        Ok(Self {
            items: planned,
            total_estimated_bytes: total_bytes,
            format,
            resize,
            watermark,
        })
    }

    /// Returns `true` if the total estimated output size exceeds `max_bytes`.
    pub const fn exceeds_budget(&self, max_bytes: u64) -> bool {
        self.total_estimated_bytes > max_bytes
    }
}

// ---------------------------------------------------------------------------
// Contact-Sheet Grid Layout Planner
// ---------------------------------------------------------------------------

/// Configuration for a multi-page contact sheet grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactSheetConfig {
    pub page_width: u32,
    pub page_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub margin: u32,
    pub gutter: u32,
    /// Reserved vertical band at the bottom of each cell for filename/EXIF caption.
    pub caption_height: u32,
}

/// Geometry of a single thumbnail cell on a contact-sheet page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactSheetCell {
    pub item_index: usize,
    pub page: usize,
    pub col: u32,
    pub row: u32,
    /// Outer cell bounding box.
    pub cell_x: u32,
    pub cell_y: u32,
    pub cell_w: u32,
    pub cell_h: u32,
    /// Aspect-fitted image placement centered inside the cell's image region.
    pub image_x: u32,
    pub image_y: u32,
    pub image_w: u32,
    pub image_h: u32,
}

/// Complete multi-page contact-sheet layout plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactSheetLayout {
    pub config: ContactSheetConfig,
    pub page_count: usize,
    pub cell_width: u32,
    pub cell_height: u32,
    pub cells: Vec<ContactSheetCell>,
}

impl ContactSheetLayout {
    /// Plan contact-sheet grid cell coordinates for a list of `(src_w, src_h)` items.
    pub fn plan(
        config: ContactSheetConfig,
        item_dimensions: &[(u32, u32)],
    ) -> Result<Self, BatchExportError> {
        if config.columns == 0 || config.rows == 0 || config.page_width == 0 || config.page_height == 0 {
            return Err(BatchExportError::InvalidLayout);
        }

        let total_h_margin = config
            .margin
            .checked_mul(2)
            .ok_or(BatchExportError::InvalidLayout)?;
        let total_h_gutter = config
            .gutter
            .checked_mul(config.columns - 1)
            .ok_or(BatchExportError::InvalidLayout)?;
        let avail_w = config
            .page_width
            .checked_sub(total_h_margin.saturating_add(total_h_gutter))
            .ok_or(BatchExportError::InvalidLayout)?;

        let total_v_margin = config
            .margin
            .checked_mul(2)
            .ok_or(BatchExportError::InvalidLayout)?;
        let total_v_gutter = config
            .gutter
            .checked_mul(config.rows - 1)
            .ok_or(BatchExportError::InvalidLayout)?;
        let avail_h = config
            .page_height
            .checked_sub(total_v_margin.saturating_add(total_v_gutter))
            .ok_or(BatchExportError::InvalidLayout)?;

        let cell_w = avail_w / config.columns;
        let cell_h = avail_h / config.rows;
        if cell_w == 0 || cell_h <= config.caption_height {
            return Err(BatchExportError::InvalidLayout);
        }
        let img_box_h = cell_h - config.caption_height;

        let per_page = (config.columns as usize)
            .checked_mul(config.rows as usize)
            .ok_or(BatchExportError::InvalidLayout)?;
        let page_count = if item_dimensions.is_empty() {
            0
        } else {
            (item_dimensions.len() + per_page - 1) / per_page
        };

        let mut cells = Vec::with_capacity(item_dimensions.len());
        for (idx, &(src_w, src_h)) in item_dimensions.iter().enumerate() {
            let page = idx / per_page;
            let slot = idx % per_page;
            let row = (slot / (config.columns as usize)) as u32;
            let col = (slot % (config.columns as usize)) as u32;

            let cell_x = config.margin + col * (cell_w + config.gutter);
            let cell_y = config.margin + row * (cell_h + config.gutter);

            let fitted = compute_output_dimensions(
                src_w,
                src_h,
                ResizePolicy::FitBox {
                    max_width: cell_w,
                    max_height: img_box_h,
                },
            )?;
            let image_x = cell_x + (cell_w - fitted.width) / 2;
            let image_y = cell_y + (img_box_h - fitted.height) / 2;

            cells.push(ContactSheetCell {
                item_index: idx,
                page,
                col,
                row,
                cell_x,
                cell_y,
                cell_w,
                cell_h,
                image_x,
                image_y,
                image_w: fitted.width,
                image_h: fitted.height,
            });
        }

        Ok(Self {
            config,
            page_count,
            cell_width: cell_w,
            cell_height: cell_h,
            cells,
        })
    }

    /// Estimate total encoded bytes across all generated contact-sheet pages.
    pub fn estimated_bytes(&self, format: ExportFormat) -> u64 {
        let per_page = format.estimate_bytes(self.config.page_width, self.config.page_height);
        per_page.saturating_mul(self.page_count as u64)
    }
}

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn resize_policies_preserve_aspect_ratio_and_crop() {
        // 4000x3000 (4:3) fit into 1000x1000 -> 1000x750
        let fit = compute_output_dimensions(
            4000,
            3000,
            ResizePolicy::FitBox {
                max_width: 1000,
                max_height: 1000,
            },
        )
        .unwrap();
        assert_eq!(fit.width, 1000);
        assert_eq!(fit.height, 750);
        assert_eq!(fit.source_crop, None);

        // Portrait 1500x3000 (1:2) fit into 1000x1000 -> 500x1000
        let fit_p = compute_output_dimensions(
            1500,
            3000,
            ResizePolicy::FitBox {
                max_width: 1000,
                max_height: 1000,
            },
        )
        .unwrap();
        assert_eq!((fit_p.width, fit_p.height), (500, 1000));

        // FillCrop 4000x3000 -> 1000x1000 square crops centered 3000x3000 at x=500, y=0
        let fill = compute_output_dimensions(
            4000,
            3000,
            ResizePolicy::FillCrop {
                width: 1000,
                height: 1000,
            },
        )
        .unwrap();
        assert_eq!((fill.width, fill.height), (1000, 1000));
        assert_eq!(fill.source_crop, Some((500, 0, 3000, 3000)));

        // Exact ignores aspect ratio
        let exact = compute_output_dimensions(
            4000,
            3000,
            ResizePolicy::Exact {
                width: 800,
                height: 800,
            },
        )
        .unwrap();
        assert_eq!((exact.width, exact.height), (800, 800));

        // Percent 25% of 4000x3000 -> 1000x750
        let pct = compute_output_dimensions(4000, 3000, ResizePolicy::Percent(25.0)).unwrap();
        assert_eq!((pct.width, pct.height), (1000, 750));
    }

    #[test]
    fn batch_export_plan_uniqueness_watermark_and_budget() {
        let items = vec![
            BatchExportItem {
                stem: "IMG_001".to_string(),
                width: 4000,
                height: 3000,
            },
            BatchExportItem {
                stem: "IMG_002".to_string(),
                width: 3000,
                height: 4000,
            },
        ];
        let wm = WatermarkSpec {
            anchor: WatermarkAnchor::BottomRight,
            width: 120,
            height: 40,
            margin: 16,
        };
        let plan = BatchExportPlan::build(
            &items,
            "{name}_{index:03}_{w}x{h}.{ext}",
            ResizePolicy::FitBox {
                max_width: 1200,
                max_height: 1200,
            },
            ExportFormat::Jpeg { quality: 85 },
            Some(wm),
        )
        .unwrap();

        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].filename, "IMG_001_001_1200x900.jpg");
        assert_eq!(plan.items[1].filename, "IMG_002_002_900x1200.jpg");
        assert_eq!(plan.items[0].watermark_pos, Some((1200 - 120 - 16, 900 - 40 - 16)));
        assert_eq!(plan.items[1].watermark_pos, Some((900 - 120 - 16, 1200 - 40 - 16)));
        assert!(plan.total_estimated_bytes > 0);
        assert!(!plan.exceeds_budget(plan.total_estimated_bytes));
        assert!(plan.exceeds_budget(plan.total_estimated_bytes - 1));
    }

    #[test]
    fn batch_export_rejects_duplicate_filenames_and_unsafe_templates() {
        let items = vec![
            BatchExportItem {
                stem: "photo".to_string(),
                width: 800,
                height: 600,
            },
            BatchExportItem {
                stem: "PHOTO".to_string(),
                width: 800,
                height: 600,
            },
        ];
        let dup = BatchExportPlan::build(
            &items,
            "{name}.{ext}",
            ResizePolicy::Percent(100.0),
            ExportFormat::Png,
            None,
        );
        assert!(matches!(dup, Err(BatchExportError::DuplicateFilename(_))));

        let bad_tpl = BatchExportPlan::build(
            &items[..1],
            "../{name}.{ext}",
            ResizePolicy::Percent(100.0),
            ExportFormat::Png,
            None,
        );
        assert_eq!(bad_tpl, Err(BatchExportError::InvalidTemplate));
    }

    #[test]
    fn contact_sheet_grid_coordinates_and_pagination() {
        // Page 1040x820, margin 20, gutter 20, 2 cols x 2 rows ->
        // avail_w = 1040 - 40 - 20 = 980 -> cell_w = 490
        // avail_h = 820 - 40 - 20 = 760 -> cell_h = 380, caption = 30 -> img_box_h = 350
        let cfg = ContactSheetConfig {
            page_width: 1040,
            page_height: 820,
            columns: 2,
            rows: 2,
            margin: 20,
            gutter: 20,
            caption_height: 30,
        };
        let dims = vec![
            (1000, 500),  // wide (2:1)
            (500, 1000),  // tall (1:2)
            (1000, 1000), // square (1:1)
            (400, 300),   // 4:3
            (1920, 1080), // spills to page 1, col 0, row 0
        ];
        let layout = ContactSheetLayout::plan(cfg, &dims).unwrap();
        assert_eq!(layout.page_count, 2);
        assert_eq!((layout.cell_width, layout.cell_height), (490, 380));
        assert_eq!(layout.cells.len(), 5);

        // Cell 0: (page 0, col 0, row 0) at (20, 20), 2:1 image -> 490x245 centered vertically in 350
        let c0 = layout.cells[0];
        assert_eq!((c0.page, c0.col, c0.row), (0, 0, 0));
        assert_eq!((c0.cell_x, c0.cell_y), (20, 20));
        assert_eq!((c0.image_w, c0.image_h), (490, 245));
        assert_eq!(c0.image_x, 20);
        assert_eq!(c0.image_y, 20 + (350 - 245) / 2);

        // Cell 1: (page 0, col 1, row 0) at (20 + 490 + 20 = 530, 20), 1:2 image -> 175x350
        let c1 = layout.cells[1];
        assert_eq!((c1.page, c1.col, c1.row), (0, 1, 0));
        assert_eq!((c1.cell_x, c1.cell_y), (530, 20));
        assert_eq!((c1.image_w, c1.image_h), (175, 350));
        assert_eq!(c1.image_x, 530 + (490 - 175) / 2);
        assert_eq!(c1.image_y, 20);

        // Cell 4: spills to page 1, (col 0, row 0)
        let c4 = layout.cells[4];
        assert_eq!((c4.page, c4.col, c4.row), (1, 0, 0));
        assert_eq!((c4.cell_x, c4.cell_y), (20, 20));

        // Byte budget scales linearly with page_count
        let est_png = layout.estimated_bytes(ExportFormat::Png);
        assert_eq!(est_png, 2 * ExportFormat::Png.estimate_bytes(1040, 820));
    }

    #[test]
    fn watermark_anchor_positions_all_corners_and_center() {
        assert_eq!(WatermarkAnchor::TopLeft.position(1000, 800, 100, 50, 10), (10, 10));
        assert_eq!(WatermarkAnchor::TopRight.position(1000, 800, 100, 50, 10), (890, 10));
        assert_eq!(WatermarkAnchor::Center.position(1000, 800, 100, 50, 10), (450, 375));
        assert_eq!(WatermarkAnchor::BottomLeft.position(1000, 800, 100, 50, 10), (10, 740));
        assert_eq!(WatermarkAnchor::BottomRight.position(1000, 800, 100, 50, 10), (890, 740));
    }

    #[test]
    fn invalid_policies_and_layouts_fail_cleanly() {
        assert_eq!(
            compute_output_dimensions(0, 100, ResizePolicy::Percent(50.0)),
            Err(BatchExportError::InvalidSourceDimensions)
        );
        assert_eq!(
            compute_output_dimensions(100, 100, ResizePolicy::Percent(0.0)),
            Err(BatchExportError::InvalidResizePolicy)
        );
        assert_eq!(
            compute_output_dimensions(
                100,
                100,
                ResizePolicy::FitBox {
                    max_width: 0,
                    max_height: 100
                }
            ),
            Err(BatchExportError::InvalidResizePolicy)
        );

        let bad_cfg = ContactSheetConfig {
            page_width: 100,
            page_height: 100,
            columns: 4,
            rows: 4,
            margin: 60,
            gutter: 10,
            caption_height: 20,
        };
        assert_eq!(
            ContactSheetLayout::plan(bad_cfg, &[(100, 100)]),
            Err(BatchExportError::InvalidLayout)
        );
    }
}
