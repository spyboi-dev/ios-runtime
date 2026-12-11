//! SwiftUI layout: propose, measure, place.
//!
//! The host SwiftUI renderer lays a view tree out the way
//! SwiftUI does: a parent proposes a size, each child chooses
//! its own size from that proposal (`measure`), and the parent
//! places children at concrete frames (`layout_stack`,
//! `layout_zstack`, `layout_grid`). Rendering then creates the
//! UIKit views at those frames. Nothing here reads frames back
//! from rendered views, so the same measure/place core can
//! drive the guest SwiftUI path when it renders frames.
//!
//! Semantics implemented (documented SwiftUI behavior):
//! - Stacks size to their content: along-axis size is the sum
//!   of child sizes plus spacing; cross-axis size is the
//!   largest child. Children align on the cross axis
//!   (default `.center`).
//! - `Spacer` and other flexible children (a child whose
//!   measured size tracks the proposal, e.g. `Color`,
//!   `ScrollView`, a `ZStack` containing one) absorb leftover
//!   along-axis space equally, down to their minimum size.
//!   A spacer's minimum length is 8pt.
//! - `ZStack` sizes to its largest child; children center.
//! - `Grid` column widths and row heights are the largest
//!   cell in each column/row; cells center in their box;
//!   default spacing is 8pt.
//! - `.padding` grows the view by the padding on every side;
//!   `.frame` fixes the given dimensions and aligns the
//!   content inside (default `.center`); `.offset` shifts the
//!   rendered position without changing the layout size;
//!   `.position` makes the view take the proposed size and
//!   centers its content on the point.
//! - The root view is proposed the safe area (screen minus
//!   47pt top and 34pt bottom insets) and centered in it,
//!   unless the root ignores the safe area.
//!
//! Text and button sizes come from recorded constants, not
//! per-node host measurement round-trips: text advances are
//! the embedded DejaVu Sans advances from
//! `coregraphics::CGFont::test_font` (the same metrics the
//! label renderer uses), and button size is the UIKit button
//! model below. The parity fixtures in
//! `tests/parity_fixtures/` record the constants for their
//! fixed strings; they are exact for the embedded font and
//! differ from Apple SF metrics, which is a recorded
//! font-metric delta class, not layout drift.
//!
//! Known limitations (recorded, not hidden): overflow
//! compression by layout priority is not modeled (children
//! keep their measured sizes and may overflow the proposal);
//! `ignoresSafeArea` is honored at the root only; `Group`
//! measures as a vertical stack instead of splicing into its
//! parent; `Divider` measures horizontally regardless of the
//! containing stack's axis; `EmptyView` still counts for
//! stack spacing.

use crate::{FrameAlignment, Modifier, StackAlignment, ViewNode};
use coregraphics::{CGColor, CGFont, CGRect, CGSize};

/// A size proposed by a parent. `f32::INFINITY` on an axis
/// means the parent places no bound on that axis (for example
/// a scroll view proposing its content height).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Proposal {
    pub width: f32,
    pub height: f32,
}

impl Proposal {
    pub fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub fn unbounded() -> Self {
        Self::new(f32::INFINITY, f32::INFINITY)
    }
}

/// Minimum length of a `Spacer` along its stack's axis.
pub const SPACER_MIN_LENGTH: f32 = 8.0;
/// Default `Grid` row/column spacing.
pub const GRID_SPACING: f32 = 8.0;
/// Font size button titles measure at.
pub const BUTTON_FONT_SIZE: f32 = 17.0;
/// Total horizontal padding inside a button (12pt per side).
pub const BUTTON_HORIZONTAL_PADDING: f32 = 24.0;
/// Total vertical padding inside a button (12pt total).
pub const BUTTON_VERTICAL_PADDING: f32 = 12.0;
/// Minimum button height.
pub const BUTTON_MIN_HEIGHT: f32 = 30.0;
/// Safe-area inset at the top of the 390x844 screen.
pub const SAFE_AREA_TOP: f32 = 47.0;
/// Safe-area inset at the bottom of the 390x844 screen.
pub const SAFE_AREA_BOTTOM: f32 = 34.0;
/// Divider thickness.
pub const DIVIDER_THICKNESS: f32 = 1.0;
/// Width a `Slider` chooses where nothing offers one: its
/// intrinsic width under an unbounded proposal. Under a
/// finite proposal the slider is flexible and takes what it
/// is offered (in a stack, the row's remaining width after
/// fixed siblings).
pub const SLIDER_INTRINSIC_WIDTH: f32 = 200.0;
/// Slider height.
pub const SLIDER_HEIGHT: f32 = 31.0;
/// A `Divider` renders as black at this fraction over the
/// inherited background, not as a fixed gray: the same
/// divider reads differently on different surfaces.
pub const DIVIDER_BLACK_FRACTION: f32 = 0.10;

/// The separator color of a `Divider` over `background`:
/// black at [`DIVIDER_BLACK_FRACTION`] composited over the
/// inherited background.
pub fn divider_color(background: CGColor) -> CGColor {
    let keep = 1.0 - DIVIDER_BLACK_FRACTION;
    CGColor::new(
        background.r * keep,
        background.g * keep,
        background.b * keep,
        background.a,
    )
}

const EPS: f32 = 0.001;

/// The size `node` chooses under `proposal`.
pub fn measure(node: &ViewNode, proposal: Proposal) -> CGSize {
    measure_ctx(node, proposal, None)
}

pub(crate) fn measure_ctx(node: &ViewNode, proposal: Proposal, font: Option<f32>) -> CGSize {
    match node {
        ViewNode::Text { text, font_size } => {
            text_size(text, font.unwrap_or(*font_size), proposal.width)
        }
        ViewNode::Image { width, height, .. } => CGSize::new(*width, *height),
        ViewNode::Button { title, .. } => button_size(title),
        ViewNode::VStack {
            spacing,
            alignment,
            children,
        } => layout_stack(children, true, *spacing, *alignment, proposal, font).size,
        ViewNode::HStack {
            spacing,
            alignment,
            children,
        } => layout_stack(children, false, *spacing, *alignment, proposal, font).size,
        ViewNode::LazyVStack { spacing, children } => {
            layout_stack(children, true, *spacing, StackAlignment::Center, proposal, font).size
        }
        ViewNode::LazyHStack { spacing, children } => {
            layout_stack(children, false, *spacing, StackAlignment::Center, proposal, font).size
        }
        ViewNode::ZStack { children } => layout_zstack(children, proposal, font).size,
        ViewNode::Grid { rows } => layout_grid(rows, proposal, font).size,
        ViewNode::LabeledContent { label, content } => {
            let label_size = text_size(label, 17.0, proposal.width);
            let content_size = measure_ctx(content, proposal, font);
            CGSize::new(
                label_size.width + 8.0 + content_size.width,
                label_size.height.max(content_size.height),
            )
        }
        ViewNode::ControlGroup { children } => {
            layout_stack(children, false, Some(0.0), StackAlignment::Center, proposal, font).size
        }
        ViewNode::ScrollView { content_size, .. } => CGSize::new(
            finite_or(proposal.width, content_size.width),
            finite_or(proposal.height, content_size.height),
        ),
        ViewNode::GeometryReader { size, .. } => *size,
        ViewNode::Canvas { width, height } => CGSize::new(*width, *height),
        ViewNode::ColorView { .. }
        | ViewNode::Rectangle
        | ViewNode::Circle
        | ViewNode::Ellipse
        | ViewNode::Capsule
        | ViewNode::RoundedRectangle { .. } => greedy_size(proposal),
        ViewNode::Spacer => greedy_size(proposal),
        ViewNode::EmptyView => CGSize::new(0.0, 0.0),
        ViewNode::Divider => CGSize::new(finite_or(proposal.width, 0.0), DIVIDER_THICKNESS),
        ViewNode::NavigationLink { title, .. } => button_size(title),
        ViewNode::Menu { label, .. } => button_size(label),
        ViewNode::PhotosPicker { title, .. } => button_size(title),
        ViewNode::ShareLink { item, .. } => button_size(item),
        ViewNode::Label {
            title,
            system_image,
        } => {
            let text = text_size(title, font.unwrap_or(17.0), proposal.width);
            let image_width = if system_image.is_some() { 28.0 } else { 0.0 };
            CGSize::new(text.width + image_width, text.height)
        }
        ViewNode::Link { title, .. } => text_size(title, font.unwrap_or(17.0), proposal.width),
        ViewNode::TextField { placeholder, text, .. } => {
            let shown = if text.is_empty() { placeholder } else { text };
            let text = text_size(shown, font.unwrap_or(17.0), f32::INFINITY);
            CGSize::new(text.width + 16.0, text.height + 12.0)
        }
        ViewNode::SecureField { placeholder, text } => {
            let shown = if text.is_empty() { placeholder } else { text };
            let text = text_size(shown, font.unwrap_or(17.0), f32::INFINITY);
            CGSize::new(text.width + 16.0, text.height + 12.0)
        }
        ViewNode::Toggle { label, .. } => {
            let text = text_size(label, font.unwrap_or(17.0), proposal.width);
            CGSize::new(text.width + 8.0 + 51.0, text.height.max(31.0))
        }
        // Flexible: takes the offered width; 200 only where
        // nothing offers one (unbounded proposal).
        ViewNode::Slider { .. } => {
            CGSize::new(finite_or(proposal.width, SLIDER_INTRINSIC_WIDTH), SLIDER_HEIGHT)
        }
        ViewNode::Stepper { .. } => CGSize::new(94.0, 29.0),
        ViewNode::ProgressView { .. } => {
            CGSize::new(finite_or(proposal.width, 100.0), 20.0)
        }
        ViewNode::Group { children } => {
            layout_stack(children, true, Some(8.0), StackAlignment::Center, proposal, font).size
        }
        ViewNode::Section { children, .. } => {
            // Header and footer are recorded, not laid out as
            // views, so the section measures as its body stack.
            layout_stack(children, true, Some(0.0), StackAlignment::Center, proposal, font).size
        }
        ViewNode::ForEach { items, content } => {
            let children: Vec<ViewNode> = items.iter().map(|item| content(item)).collect();
            layout_stack(&children, true, Some(8.0), StackAlignment::Center, proposal, font).size
        }
        ViewNode::DisclosureGroup { children, .. } => {
            let body =
                layout_stack(children, true, Some(8.0), StackAlignment::Center, proposal, font).size;
            let line = CGFont::test_font(17.0).line_height();
            CGSize::new(body.width, body.height + line)
        }
        ViewNode::Modified { child, modifier } => measure_modified(child, modifier, proposal, font),
        // Containers that take the whole proposal.
        ViewNode::List { .. }
        | ViewNode::Form { .. }
        | ViewNode::NavigationView { .. }
        | ViewNode::NavigationStack { .. }
        | ViewNode::Sheet { .. }
        | ViewNode::FullScreenCover { .. }
        | ViewNode::Popover { .. }
        | ViewNode::TabView { .. }
        | ViewNode::LazyVGrid { .. }
        | ViewNode::LazyHGrid { .. }
        | ViewNode::Chart { .. }
        | ViewNode::Map { .. }
        | ViewNode::ContentUnavailable { .. }
        | ViewNode::Picker { .. }
        | ViewNode::DatePicker { .. }
        | ViewNode::ColorPicker { .. }
        | ViewNode::TextEditor { .. }
        | ViewNode::OutlineGroup { .. }
        | ViewNode::Gauge { .. }
        | ViewNode::AsyncImage { .. }
        | ViewNode::Alert { .. }
        // A scroll-position wrapper renders a scroll view,
        // which takes the offered size like `ScrollView`.
        | ViewNode::ScrollPosition { .. } => greedy_size(proposal),
        // Wrappers that size exactly as their child.
        ViewNode::Environment { child, .. }
        | ViewNode::PreferenceKey { child, .. }
        | ViewNode::MatchedGeometryEffect { child, .. }
        | ViewNode::Toolbar { child, .. }
        | ViewNode::ConfirmationDialog { child, .. }
        | ViewNode::Searchable { child, .. }
        | ViewNode::Refreshable { child, .. }
        | ViewNode::OnChange { child, .. }
        | ViewNode::Task { child, .. }
        | ViewNode::OnAppear { child, .. }
        | ViewNode::OnDisappear { child, .. }
        | ViewNode::OnReceive { child, .. }
        | ViewNode::EnvironmentObject { child, .. }
        | ViewNode::Focused { child, .. }
        | ViewNode::KeyboardShortcut { child, .. }
        | ViewNode::Draggable { child, .. }
        | ViewNode::DropDestination { child, .. }
        | ViewNode::FileImporter { child, .. }
        | ViewNode::FileExporter { child, .. }
        | ViewNode::Print { child, .. }
        | ViewNode::Share { child, .. }
        | ViewNode::OpenURL { child, .. }
        | ViewNode::WebAuthenticationSession { child, .. }
        | ViewNode::SwipeActions { child, .. }
        | ViewNode::NavigationTitle { child, .. }
        | ViewNode::TabItem { child, .. }
        | ViewNode::Badge { child, .. }
        | ViewNode::HoverEffect { child, .. }
        | ViewNode::Focusable { child, .. }
        | ViewNode::AccessibilityHidden { child, .. }
        | ViewNode::DynamicTypeSize { child, .. }
        | ViewNode::PreferredColorScheme { child, .. }
        | ViewNode::StatusBarHidden { child, .. }
        | ViewNode::NavigationBarHidden { child, .. }
        | ViewNode::NavigationBarBackButtonHidden { child, .. }
        | ViewNode::InteractiveDismissDisabled { child, .. }
        | ViewNode::PresentationDetents { child, .. }
        | ViewNode::PresentationDragIndicator { child, .. }
        | ViewNode::PresentationBackground { child, .. }
        | ViewNode::PresentationCornerRadius { child, .. }
        | ViewNode::OnHover { child, .. }
        | ViewNode::OnTapGesture { child, .. }
        | ViewNode::OnLongPressGesture { child, .. }
        | ViewNode::Gesture { child, .. }
        | ViewNode::SimultaneousGesture { child, .. }
        | ViewNode::HighPriorityGesture { child, .. }
        | ViewNode::ScrollViewReader { child, .. }
        | ViewNode::TimelineView { child, .. }
        | ViewNode::ContextMenu { child, .. }
        | ViewNode::StateView { child, .. } => measure_ctx(child, proposal, font),
    }
}

fn measure_modified(
    child: &ViewNode,
    modifier: &Modifier,
    proposal: Proposal,
    font: Option<f32>,
) -> CGSize {
    match modifier {
        Modifier::Padding(amount) => {
            let inner = Proposal::new(
                shrink_axis(proposal.width, 2.0 * amount),
                shrink_axis(proposal.height, 2.0 * amount),
            );
            let size = measure_ctx(child, inner, font);
            CGSize::new(size.width + 2.0 * amount, size.height + 2.0 * amount)
        }
        Modifier::Frame { width, height, .. } => {
            let child_proposal = Proposal::new(
                width.unwrap_or(proposal.width),
                height.unwrap_or(proposal.height),
            );
            let size = measure_ctx(child, child_proposal, font);
            CGSize::new(width.unwrap_or(size.width), height.unwrap_or(size.height))
        }
        Modifier::Position { .. } => {
            let size = measure_ctx(child, proposal, font);
            CGSize::new(
                finite_or(proposal.width, size.width),
                finite_or(proposal.height, size.height),
            )
        }
        Modifier::Font(size) => measure_ctx(child, proposal, Some(*size)),
        _ => measure_ctx(child, proposal, font),
    }
}

/// The frame `child` occupies inside a `.frame` box of
/// `box_size`, aligned per `alignment`. Coordinates are
/// local to the box.
pub(crate) fn frame_child_frame(
    child: &ViewNode,
    box_size: CGSize,
    alignment: FrameAlignment,
    font: Option<f32>,
) -> CGRect {
    let size = measure_ctx(child, Proposal::new(box_size.width, box_size.height), font);
    let (fx, fy) = alignment_factors(alignment);
    CGRect::new(
        (box_size.width - size.width) * fx,
        (box_size.height - size.height) * fy,
        size.width,
        size.height,
    )
}

fn alignment_factors(alignment: FrameAlignment) -> (f32, f32) {
    match alignment {
        FrameAlignment::TopLeading => (0.0, 0.0),
        FrameAlignment::Top => (0.5, 0.0),
        FrameAlignment::TopTrailing => (1.0, 0.0),
        FrameAlignment::Leading => (0.0, 0.5),
        FrameAlignment::Center => (0.5, 0.5),
        FrameAlignment::Trailing => (1.0, 0.5),
        FrameAlignment::BottomLeading => (0.0, 1.0),
        FrameAlignment::Bottom => (0.5, 1.0),
        FrameAlignment::BottomTrailing => (1.0, 1.0),
    }
}

/// A laid-out container: its chosen size and each child's
/// frame in container-local coordinates.
pub struct ContainerLayout {
    pub size: CGSize,
    pub child_frames: Vec<CGRect>,
}

/// Lay out a stack's children under `proposal`.
pub fn layout_stack(
    children: &[ViewNode],
    vertical: bool,
    spacing: Option<f32>,
    alignment: StackAlignment,
    proposal: Proposal,
    font: Option<f32>,
) -> ContainerLayout {
    let axis = if vertical {
        crate::StackAxis::Vertical
    } else {
        crate::StackAxis::Horizontal
    };
    let gaps = crate::stack_gaps(children, axis, spacing);
    layout_stack_ctx(children, vertical, &gaps, alignment, proposal, font)
}

pub(crate) fn layout_stack_ctx(
    children: &[ViewNode],
    vertical: bool,
    gaps: &[f32],
    alignment: StackAlignment,
    proposal: Proposal,
    font: Option<f32>,
) -> ContainerLayout {
    let n = children.len();
    if n == 0 {
        return ContainerLayout {
            size: CGSize::new(0.0, 0.0),
            child_frames: Vec::new(),
        };
    }
    let proposed_along = if vertical { proposal.height } else { proposal.width };

    // Measure every child, and find the flexible ones: spacers,
    // plus children whose along-axis size tracks the proposal
    // (measured size equals the proposal but shrinks when the
    // proposal shrinks to zero).
    let mut along: Vec<f32> = Vec::with_capacity(n);
    let mut cross: Vec<f32> = Vec::with_capacity(n);
    let mut flexible: Vec<bool> = Vec::with_capacity(n);
    let mut min_along: Vec<f32> = Vec::with_capacity(n);
    for child in children {
        let size = measure_ctx(child, proposal, font);
        let (a, c) = axis_parts(size, vertical);
        along.push(a);
        cross.push(c);
        if is_spacer(child) {
            flexible.push(true);
            min_along.push(SPACER_MIN_LENGTH);
        } else if proposed_along.is_finite() && (a - proposed_along).abs() <= EPS {
            let zero_proposal = if vertical {
                Proposal::new(proposal.width, 0.0)
            } else {
                Proposal::new(0.0, proposal.height)
            };
            let zero_along = axis_parts(measure_ctx(child, zero_proposal, font), vertical).0;
            if zero_along < proposed_along - EPS {
                flexible.push(true);
                min_along.push(zero_along);
            } else {
                flexible.push(false);
                min_along.push(a);
            }
        } else {
            flexible.push(false);
            min_along.push(a);
        }
    }

    let spacing_total: f32 = gaps.iter().sum();
    let base_total: f32 = (0..n)
        .map(|i| if flexible[i] { min_along[i] } else { along[i] })
        .sum::<f32>()
        + spacing_total;
    let flex_count = flexible.iter().filter(|f| **f).count();
    let stack_along = if flex_count > 0 && proposed_along.is_finite() {
        proposed_along.max(base_total)
    } else {
        base_total
    };
    if flex_count > 0 {
        let extra = ((stack_along - base_total) / flex_count as f32).max(0.0);
        for i in 0..n {
            if flexible[i] {
                along[i] = min_along[i] + extra;
            }
        }
    }

    let stack_cross = (0..n)
        .filter(|i| !is_spacer(&children[*i]))
        .map(|i| cross[i])
        .fold(0.0f32, f32::max);
    for i in 0..n {
        if is_spacer(&children[i]) {
            cross[i] = stack_cross;
        }
    }

    let mut child_frames = Vec::with_capacity(n);
    let mut cursor = 0.0f32;
    for i in 0..n {
        let cross_pos = match alignment {
            StackAlignment::Leading => 0.0,
            StackAlignment::Center => (stack_cross - cross[i]) / 2.0,
            StackAlignment::Trailing => stack_cross - cross[i],
        };
        let frame = if vertical {
            CGRect::new(cross_pos, cursor, cross[i], along[i])
        } else {
            CGRect::new(cursor, cross_pos, along[i], cross[i])
        };
        child_frames.push(frame);
        cursor += along[i] + gaps.get(i).copied().unwrap_or(0.0);
    }

    let size = if vertical {
        CGSize::new(stack_cross, stack_along)
    } else {
        CGSize::new(stack_along, stack_cross)
    };
    ContainerLayout { size, child_frames }
}

/// Lay out a `ZStack`'s children under `proposal`.
pub fn layout_zstack(
    children: &[ViewNode],
    proposal: Proposal,
    font: Option<f32>,
) -> ContainerLayout {
    layout_zstack_ctx(children, proposal, font)
}

pub(crate) fn layout_zstack_ctx(
    children: &[ViewNode],
    proposal: Proposal,
    font: Option<f32>,
) -> ContainerLayout {
    let sizes: Vec<CGSize> = children
        .iter()
        .map(|child| measure_ctx(child, proposal, font))
        .collect();
    let width = sizes.iter().map(|s| s.width).fold(0.0f32, f32::max);
    let height = sizes.iter().map(|s| s.height).fold(0.0f32, f32::max);
    let child_frames = sizes
        .iter()
        .map(|size| {
            CGRect::new(
                (width - size.width) / 2.0,
                (height - size.height) / 2.0,
                size.width,
                size.height,
            )
        })
        .collect();
    ContainerLayout {
        size: CGSize::new(width, height),
        child_frames,
    }
}

/// A laid-out grid: its chosen size and each cell's frame in
/// grid-local coordinates, row-major.
pub struct GridLayout {
    pub size: CGSize,
    pub cell_frames: Vec<Vec<CGRect>>,
}

/// Lay out a `Grid`'s cells under `proposal`.
pub fn layout_grid(
    rows: &[Vec<ViewNode>],
    proposal: Proposal,
    font: Option<f32>,
) -> GridLayout {
    layout_grid_ctx(rows, proposal, font)
}

pub(crate) fn layout_grid_ctx(
    rows: &[Vec<ViewNode>],
    proposal: Proposal,
    font: Option<f32>,
) -> GridLayout {
    let row_count = rows.len();
    let col_count = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    if row_count == 0 || col_count == 0 {
        return GridLayout {
            size: CGSize::new(0.0, 0.0),
            cell_frames: Vec::new(),
        };
    }
    let sizes: Vec<Vec<CGSize>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| measure_ctx(cell, proposal, font))
                .collect()
        })
        .collect();
    let col_widths: Vec<f32> = (0..col_count)
        .map(|col| {
            sizes
                .iter()
                .filter_map(|row| row.get(col))
                .map(|size| size.width)
                .fold(0.0f32, f32::max)
        })
        .collect();
    let row_heights: Vec<f32> = sizes
        .iter()
        .map(|row| row.iter().map(|size| size.height).fold(0.0f32, f32::max))
        .collect();
    let total_width =
        col_widths.iter().sum::<f32>() + GRID_SPACING * (col_count - 1) as f32;
    let total_height =
        row_heights.iter().sum::<f32>() + GRID_SPACING * (row_count - 1) as f32;

    let mut cell_frames = Vec::with_capacity(row_count);
    let mut y = 0.0f32;
    for (row_index, row) in sizes.iter().enumerate() {
        let mut frames = Vec::with_capacity(row.len());
        let mut x = 0.0f32;
        for (col_index, size) in row.iter().enumerate() {
            frames.push(CGRect::new(
                x + (col_widths[col_index] - size.width) / 2.0,
                y + (row_heights[row_index] - size.height) / 2.0,
                size.width,
                size.height,
            ));
            x += col_widths[col_index] + GRID_SPACING;
        }
        cell_frames.push(frames);
        y += row_heights[row_index] + GRID_SPACING;
    }
    GridLayout {
        size: CGSize::new(total_width, total_height),
        cell_frames,
    }
}

/// Text size at `font_size`, wrapped to `max_width` (word
/// wrap, long words split by character — the same wrapping
/// the label renderer applies, so measured and rendered
/// geometry agree).
pub fn text_size(text: &str, font_size: f32, max_width: f32) -> CGSize {
    let font = CGFont::test_font(font_size);
    let lines = wrap_lines(text, &font, max_width);
    let width = lines
        .iter()
        .map(|line| font.measure_text(line))
        .fold(0.0f32, f32::max);
    CGSize::new(width, lines.len() as f32 * font.line_height())
}

/// Button size for `title` under the recorded button model:
/// title measured at 17pt, plus 24pt horizontal padding,
/// height at least 30pt. Matches the UIKit button intrinsic
/// size the renderer produces.
pub fn button_size(title: &str) -> CGSize {
    let font = CGFont::test_font(BUTTON_FONT_SIZE);
    let width = (font.measure_text(title) + BUTTON_HORIZONTAL_PADDING).ceil();
    let height = (font.line_height() + BUTTON_VERTICAL_PADDING)
        .max(BUTTON_MIN_HEIGHT)
        .ceil();
    CGSize::new(width, height)
}

fn wrap_lines(text: &str, font: &CGFont, max_width: f32) -> Vec<String> {
    let width = if max_width.is_finite() && max_width > 0.0 {
        max_width
    } else {
        f32::INFINITY
    };
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_width = 0.0f32;
        let space_width = font.advance(' ');
        for word in paragraph.split(' ') {
            let word_width = font.measure_text(word);
            if line.is_empty() {
                if word_width <= width {
                    line = word.to_string();
                    line_width = word_width;
                } else {
                    let mut rest = word;
                    while font.measure_text(rest) > width {
                        let mut take = 0usize;
                        let mut w = 0.0f32;
                        for ch in rest.chars() {
                            let cw = font.advance(ch);
                            if w + cw > width && take > 0 {
                                break;
                            }
                            w += cw;
                            take += ch.len_utf8();
                        }
                        if take == 0 {
                            take = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(0);
                        }
                        lines.push(rest[..take].to_string());
                        rest = &rest[take..];
                    }
                    line = rest.to_string();
                    line_width = font.measure_text(rest);
                }
            } else if line_width + space_width + word_width <= width {
                line.push(' ');
                line.push_str(word);
                line_width += space_width + word_width;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_string()));
                line_width = word_width;
                if word_width > width {
                    // The new line's word alone overflows: split
                    // it the same way an opening long word is.
                    let mut rest = line.clone();
                    let mut split = Vec::new();
                    while font.measure_text(&rest) > width {
                        let mut take = 0usize;
                        let mut w = 0.0f32;
                        for ch in rest.chars() {
                            let cw = font.advance(ch);
                            if w + cw > width && take > 0 {
                                break;
                            }
                            w += cw;
                            take += ch.len_utf8();
                        }
                        if take == 0 {
                            take = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(0);
                        }
                        split.push(rest[..take].to_string());
                        rest = rest[take..].to_string();
                    }
                    lines.extend(split);
                    line = rest;
                    line_width = font.measure_text(&line);
                }
            }
        }
        lines.push(line);
    }
    lines
}

fn is_spacer(node: &ViewNode) -> bool {
    match node {
        ViewNode::Spacer => true,
        ViewNode::Modified { child, .. } => is_spacer(child),
        _ => false,
    }
}

fn axis_parts(size: CGSize, vertical: bool) -> (f32, f32) {
    if vertical {
        (size.height, size.width)
    } else {
        (size.width, size.height)
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

fn greedy_size(proposal: Proposal) -> CGSize {
    CGSize::new(finite_or(proposal.width, 0.0), finite_or(proposal.height, 0.0))
}

fn shrink_axis(value: f32, amount: f32) -> f32 {
    if value.is_finite() {
        (value - amount).max(0.0)
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slider() -> ViewNode {
        ViewNode::slider(0.0, 1.0, 0.5)
    }

    #[test]
    fn slider_intrinsic_width_is_200_when_unconstrained() {
        // Nothing offers a width: the slider chooses its
        // intrinsic 200, not the proposal-tracking width.
        let size = measure(&slider(), Proposal::unbounded());
        assert_eq!(size.width, SLIDER_INTRINSIC_WIDTH);
        assert_eq!(size.height, SLIDER_HEIGHT);
    }

    #[test]
    fn slider_takes_the_offered_width() {
        let size = measure(&slider(), Proposal::new(600.0, 100.0));
        assert_eq!(size.width, 600.0);
    }

    #[test]
    fn slider_takes_remaining_row_width_beside_fixed_text() {
        // HStack { Slider; Text("50").frame(width: 32) } in a
        // 600-wide row, spacing 8: the slider is flexible and
        // takes 600 - 32 - 8 = 560 (>500), the text keeps 32.
        let children = vec![
            slider(),
            ViewNode::text("50").frame(Some(32.0), None),
        ];
        let layout = layout_stack(
            &children,
            false,
            Some(8.0),
            StackAlignment::Center,
            Proposal::new(600.0, 100.0),
            None,
        );
        assert_eq!(layout.size.width, 600.0);
        assert_eq!(layout.child_frames[0].width(), 560.0);
        assert!(layout.child_frames[0].width() > 500.0);
        assert_eq!(layout.child_frames[1].x(), 568.0);
        assert_eq!(layout.child_frames[1].width(), 32.0);
    }

    #[test]
    fn slider_in_unbounded_row_keeps_intrinsic_width() {
        let children = vec![slider(), ViewNode::text("50").frame(Some(32.0), None)];
        let layout = layout_stack(
            &children,
            false,
            Some(8.0),
            StackAlignment::Center,
            Proposal::unbounded(),
            None,
        );
        assert_eq!(layout.child_frames[0].width(), SLIDER_INTRINSIC_WIDTH);
        assert_eq!(layout.size.width, 240.0);
    }

    #[test]
    fn divider_color_is_ten_percent_black_over_background() {
        // Measured oracle value: 214 on a 237 background
        // (237 * 0.9 = 213.3, within a step of 214).
        let background = CGColor::from_rgba_u8(237, 237, 237, 255);
        let separator = divider_color(background);
        for channel in [separator.r, separator.g, separator.b] {
            assert!(
                (channel * 255.0 - 214.0).abs() <= 1.0,
                "channel {} not within a step of 214",
                channel * 255.0
            );
        }
        assert_eq!(separator.a, 1.0);
    }

    #[test]
    fn divider_color_tracks_the_surface() {
        // The same divider reads differently on different
        // surfaces: white gives 229.5, red keeps its hue at
        // 90% strength. A fixed gray would fail both.
        let on_white = divider_color(CGColor::white());
        assert!((on_white.r * 255.0 - 229.5).abs() < 0.01);
        let on_red = divider_color(CGColor::red());
        assert!((on_red.r - 0.9).abs() < 0.001);
        assert_eq!(on_red.g, 0.0);
        assert_eq!(on_red.b, 0.0);
    }
}
