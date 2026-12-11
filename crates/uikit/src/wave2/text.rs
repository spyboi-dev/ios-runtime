//! Wave 2 text, fonts, colors, images, and TextKit.

use crate::wave2::*;
use crate::*;
use coregraphics::{CGColor, CGFont, CGRect, CGSize};
use std::collections::HashMap;

/// TextKit object state (storages, layout managers,
/// containers, and the TextKit 2 element tree).
#[derive(Debug, Default)]
pub struct TextKitState {
    pub storages: HashMap<u64, TextStorageState>,
    pub layout_managers: HashMap<u64, LayoutManagerState>,
    pub containers: HashMap<u64, TextContainerState>,
    pub content_storages: HashMap<u64, ContentStorageState>,
    pub layout_managers2: HashMap<u64, LayoutManager2State>,
    pub elements: HashMap<u64, TextElementState>,
    pub ranges: HashMap<u64, (u64, u64)>,
    pub locations: HashMap<u64, u64>,
    pub attachments: HashMap<u64, AttachmentState>,
    pub shadows: HashMap<u64, ShadowState>,
    pub tabs: HashMap<u64, (f32, i64)>,
    pub lists: HashMap<u64, (String, u64)>,
    pub blocks: HashMap<u64, (f32, f32, f32)>,
    pub table_blocks: HashMap<u64, TableBlockState>,
    pub viewport_controllers: HashMap<u64, ViewportControllerState>,
    pub paragraph_styles: HashMap<u64, ParagraphStyleState>,
}

/// NSTextTableBlock placement.
#[derive(Debug, Clone, Default)]
pub struct TableBlockState {
    pub table: u64,
    pub starting_row: i64,
    pub row_span: i64,
    pub starting_column: i64,
    pub column_span: i64,
}

/// NSTextViewportLayoutController state.
#[derive(Debug, Clone, Default)]
pub struct ViewportControllerState {
    pub bounds: CGRect,
    pub layout_manager: u64,
    pub delegate: ObjRef,
}

/// Paragraph style values carried for NSTextParagraph.
#[derive(Debug, Clone, Default)]
pub struct ParagraphStyleState {
    pub alignment: i64,
    pub line_spacing: f32,
    pub paragraph_spacing: f32,
    pub first_line_head_indent: f32,
    pub head_indent: f32,
    pub tail_indent: f32,
    pub line_break_mode: i64,
    pub minimum_line_height: f32,
    pub maximum_line_height: f32,
}

#[derive(Debug, Clone, Default)]
pub struct TextStorageState {
    pub runs: Vec<AttrRun>,
    pub layout_managers: Vec<u64>,
    pub delegate: ObjRef,
    pub edited_range: (u64, u64),
    pub edited_mask: u64,
    pub change_in_length: i64,
    pub fixes_attributes: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutManagerState {
    pub storage: u64,
    pub containers: Vec<u64>,
    pub delegate: ObjRef,
    pub allows_non_contiguous: bool,
    pub hyphenation_factor: f32,
    pub shows_invisible: bool,
    pub shows_control: bool,
    pub uses_font_leading: bool,
    pub default_attachment_scaling: i64,
    pub background_layout_enabled: bool,
    pub limits_suspicious: bool,
}

impl Default for TextContainerState {
    fn default() -> Self {
        Self {
            size: CGSize::new(0.0, 0.0),
            line_fragment_padding: 5.0,
            maximum_lines: 0,
            line_break_mode: 0,
            width_tracks_view: false,
            height_tracks_view: false,
            layout_manager: 0,
            text_view: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextContainerState {
    pub size: CGSize,
    pub line_fragment_padding: f32,
    pub maximum_lines: i64,
    pub line_break_mode: i64,
    pub width_tracks_view: bool,
    pub height_tracks_view: bool,
    pub layout_manager: u64,
    pub text_view: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ContentStorageState {
    pub runs: Vec<AttrRun>,
    pub layout_managers: Vec<u64>,
    pub delegate: ObjRef,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutManager2State {
    pub content_storage: u64,
    pub container: u64,
    pub delegate: ObjRef,
}

#[derive(Debug, Clone, Default)]
pub struct TextElementState {
    pub runs: Vec<AttrRun>,
    pub range: (u64, u64),
    pub content_storage: u64,
    pub kind: i64,
    pub paragraph_style: u64,
}

#[derive(Debug, Clone, Default)]
pub struct AttachmentState {
    pub image: u64,
    pub bounds: CGRect,
    pub data: Vec<u8>,
    pub file_type: String,
}

#[derive(Debug, Clone, Default)]
pub struct ShadowState {
    pub offset: (f32, f32),
    pub blur_radius: f32,
    pub color: Option<CGColor>,
}

pub fn declared_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    match class {
        "UIFont" => vec![
            ("fontWithName:size:", "@@:@d"),
            ("fontWithDescriptor:size:", "@@:@d"),
            ("systemFontOfSize:", "@@:d"),
            ("systemFontOfSize:weight:", "@@:dd"),
            ("boldSystemFontOfSize:", "@@:d"),
            ("italicSystemFontOfSize:", "@@:d"),
            ("monospacedSystemFontOfSize:weight:", "@@:dd"),
            ("monospacedDigitSystemFontOfSize:weight:", "@@:dd"),
            ("preferredFontForTextStyle:", "@@:@"),
            ("preferredFontForTextStyle:compatibleWithTraitCollection:", "@@:@@"),
            ("labelFontSize", "d@:"),
            ("buttonFontSize", "d@:"),
            ("smallSystemFontSize", "d@:"),
            ("systemFontSize", "d@:"),
            ("familyNames", "@@:"),
            ("fontNamesForFamilyName:", "@@:@"),
            ("fontWithSize:", "@@:d"),
            ("fontDescriptor", "@@:"),
            ("fontName", "@@:"),
            ("familyName", "@@:"),
            ("pointSize", "d@:"),
            ("ascender", "d@:"),
            ("descender", "d@:"),
            ("capHeight", "d@:"),
            ("xHeight", "d@:"),
            ("lineHeight", "d@:"),
            ("leading", "d@:"),
            ("underlinePosition", "d@:"),
            ("underlineThickness", "d@:"),
        ],
        "UIFontDescriptor" => vec![
            ("fontDescriptorWithFontAttributes:", "@@:@"),
            ("fontDescriptorWithName:size:", "@@:@d"),
            ("preferredFontDescriptorWithTextStyle:", "@@:@"),
            ("preferredFontDescriptorWithTextStyle:compatibleWithTraitCollection:", "@@:@@"),
            ("descriptorWithSize:", "@@:d"),
            ("descriptorWithSymbolicTraits:", "@@:Q"),
            ("descriptorWithFamily:", "@@:@"),
            ("descriptorWithFace:", "@@:@"),
            ("descriptorWithDesign:", "@@:@"),
            ("descriptorByAddingAttributes:", "@@:@"),
            ("objectForKey:", "@@:@"),
            ("pointSize", "d@:"),
            ("symbolicTraits", "Q@:"),
            ("fontAttributes", "@@:"),
            ("matchingFontDescriptorsWithMandatoryKeys:", "@@:@"),
            ("matchingFontDescriptorWithMandatoryKeys:", "@@:@"),
            ("fontDescriptorWithTextStyle:", "@@:@"),
            ("postscriptName", "@@:"),
            ("familyName", "@@:"),
            ("styleName", "@@:"),
        ],
        "UIColor" => vec![
            ("colorWithRed:green:blue:alpha:", "@@:dddd"),
            ("colorWithWhite:alpha:", "@@:dd"),
            ("colorWithHue:saturation:brightness:alpha:", "@@:dddd"),
            ("colorWithDisplayP3Red:green:blue:alpha:", "@@:dddd"),
            ("colorWithCGColor:", "@@:^v"),
            ("colorWithPatternImage:", "@@:@"),
            ("colorWithDynamicProvider:", "@@:@"),
            ("colorWithColorSpace:components:", "@@:@^d"),
            ("initWithRed:green:blue:alpha:", "@@:dddd"),
            ("initWithWhite:alpha:", "@@:dd"),
            ("initWithHue:saturation:brightness:alpha:", "@@:dddd"),
            ("initWithDisplayP3Red:green:blue:alpha:", "@@:dddd"),
            ("initWithCGColor:", "@@:^v"),
            ("initWithPatternImage:", "@@:@"),
            ("initWithDynamicProvider:", "@@:@"),
            ("blackColor", "@@:"),
            ("whiteColor", "@@:"),
            ("clearColor", "@@:"),
            ("redColor", "@@:"),
            ("greenColor", "@@:"),
            ("blueColor", "@@:"),
            ("cyanColor", "@@:"),
            ("magentaColor", "@@:"),
            ("yellowColor", "@@:"),
            ("orangeColor", "@@:"),
            ("purpleColor", "@@:"),
            ("brownColor", "@@:"),
            ("grayColor", "@@:"),
            ("darkGrayColor", "@@:"),
            ("lightGrayColor", "@@:"),
            ("labelColor", "@@:"),
            ("secondaryLabelColor", "@@:"),
            ("tertiaryLabelColor", "@@:"),
            ("quaternaryLabelColor", "@@:"),
            ("placeholderTextColor", "@@:"),
            ("separatorColor", "@@:"),
            ("opaqueSeparatorColor", "@@:"),
            ("linkColor", "@@:"),
            ("systemBackgroundColor", "@@:"),
            ("secondarySystemBackgroundColor", "@@:"),
            ("tertiarySystemBackgroundColor", "@@:"),
            ("systemGroupedBackgroundColor", "@@:"),
            ("secondarySystemGroupedBackgroundColor", "@@:"),
            ("tertiarySystemGroupedBackgroundColor", "@@:"),
            ("systemBlueColor", "@@:"),
            ("systemGreenColor", "@@:"),
            ("systemIndigoColor", "@@:"),
            ("systemOrangeColor", "@@:"),
            ("systemPinkColor", "@@:"),
            ("systemPurpleColor", "@@:"),
            ("systemRedColor", "@@:"),
            ("systemTealColor", "@@:"),
            ("systemYellowColor", "@@:"),
            ("systemMintColor", "@@:"),
            ("systemCyanColor", "@@:"),
            ("systemGrayColor", "@@:"),
            ("systemGray2Color", "@@:"),
            ("systemGray3Color", "@@:"),
            ("systemGray4Color", "@@:"),
            ("systemGray5Color", "@@:"),
            ("systemGray6Color", "@@:"),
            ("systemFillColor", "@@:"),
            ("secondarySystemFillColor", "@@:"),
            ("tertiarySystemFillColor", "@@:"),
            ("quaternarySystemFillColor", "@@:"),
            ("lightTextColor", "@@:"),
            ("darkTextColor", "@@:"),
            ("colorWithAlphaComponent:", "@@:d"),
            ("CGColor", "^v@:"),
            ("getRed:green:blue:alpha:", "B@:^d^d^d^d"),
            ("getWhite:alpha:", "B@:^d^d"),
            ("getHue:saturation:brightness:alpha:", "B@:^d^d^d^d"),
            ("resolvedColorWithTraitCollection:", "@@:@"),
            ("isEqual:", "B@:@"),
            ("setFill", "v@:"),
            ("setStroke", "v@:"),
            ("set", "v@:"),
        ],
        "UIImage" => vec![
            ("imageNamed:", "@@:@"),
            ("imageNamed:inBundle:compatibleWithTraitCollection:", "@@:@@@"),
            ("imageWithData:", "@@:@"),
            ("imageWithData:scale:", "@@:@d"),
            ("imageWithContentsOfFile:", "@@:@"),
            ("imageWithCGImage:", "@@:^v"),
            ("imageWithCGImage:scale:orientation:", "@@:^vdq"),
            ("systemImageNamed:", "@@:@"),
            ("systemImageNamed:withConfiguration:", "@@:@@"),
            ("systemImageNamed:compatibleWithTraitCollection:", "@@:@@"),
            ("imageWithSystemSymbolName:accessibilityDescription:", "@@:@@"),
            ("imageWithSystemSymbolName:variableValue:accessibilityDescription:", "@@:@d@"),
            ("initWithData:", "@@:@"),
            ("initWithData:scale:", "@@:@d"),
            ("initWithContentsOfFile:", "@@:@"),
            ("initWithCGImage:", "@@:^v"),
            ("initWithCGImage:scale:orientation:", "@@:^vdq"),
            ("initWithSystemSymbolName:accessibilityDescription:", "@@:@@"),
            ("initWithSystemSymbolName:variableValue:accessibilityDescription:", "@@:@d@"),
            ("initWithSymbolImage:", "@@:@"),
            ("size", "{CGSize}@:"),
            ("scale", "d@:"),
            ("imageOrientation", "q@:"),
            ("renderingMode", "q@:"),
            ("capInsets", "{UIEdgeInsets}@:"),
            ("alignmentRectInsets", "{UIEdgeInsets}@:"),
            ("CGImage", "^v@:"),
            ("withRenderingMode:", "@@:q"),
            ("resizableImageWithCapInsets:", "@@:{UIEdgeInsets}"),
            ("resizableImageWithCapInsets:resizingMode:", "@@:{UIEdgeInsets}q"),
            ("imageWithAlignmentRectInsets:", "@@:{UIEdgeInsets}"),
            ("withTintColor:", "@@:@"),
            ("withTintColor:renderingMode:", "@@:@q"),
            ("applyingSymbolConfiguration:", "@@:@"),
            ("withSymbolConfiguration:", "@@:@"),
            ("withConfiguration:", "@@:@"),
            ("symbolConfiguration", "@@:"),
            ("isSymbolImage", "B@:"),
            ("hasBaseline", "B@:"),
            ("baselineOffsetFromBottom", "d@:"),
            ("imageWithBaselineOffsetFromBottom:", "@@:d"),
            ("drawAtPoint:", "v@:{CGPoint}"),
            ("drawAtPoint:blendMode:alpha:", "v@:{CGPoint}qd"),
            ("drawInRect:", "v@:{CGRect}"),
            ("drawInRect:blendMode:alpha:", "v@:{CGRect}qd"),
            ("drawAsPatternInRect:", "v@:{CGRect}"),
            ("flippedImage", "@@:"),
            ("imageFlippedForRightToLeftLayoutDirection", "@@:"),
        ],
        "UIImageSymbolConfiguration" => vec![
            ("configurationWithPointSize:", "@@:d"),
            ("configurationWithPointSize:weight:", "@@:dd"),
            ("configurationWithPointSize:weight:scale:", "@@:ddq"),
            ("configurationWithFont:", "@@:@"),
            ("configurationWithFont:scale:", "@@:@q"),
            ("configurationWithScale:", "@@:q"),
            ("configurationWithTextStyle:", "@@:@"),
            ("configurationWithTextStyle:scale:", "@@:@q"),
            ("configurationWithWeight:", "@@:d"),
            ("configurationWithSymbolConfiguration:", "@@:@"),
            ("configurationByApplyingConfiguration:", "@@:@"),
            ("pointSize", "d@:"),
            ("weight", "d@:"),
            ("scale", "q@:"),
            ("textStyle", "@@:"),
            ("isEqual:", "B@:@"),
        ],
        "UILabel" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setFont:", "v@:@"),
            ("font", "@@:"),
            ("setTextColor:", "v@:@"),
            ("textColor", "@@:"),
            ("setTextAlignment:", "v@:q"),
            ("textAlignment", "q@:"),
            ("setNumberOfLines:", "v@:q"),
            ("numberOfLines", "q@:"),
            ("setLineBreakMode:", "v@:q"),
            ("lineBreakMode", "q@:"),
            ("setHighlighted:", "v@:B"),
            ("isHighlighted", "B@:"),
            ("setHighlightedTextColor:", "v@:@"),
            ("highlightedTextColor", "@@:"),
            ("setShadowColor:", "v@:@"),
            ("shadowColor", "@@:"),
            ("setShadowOffset:", "v@:{CGSize}"),
            ("shadowOffset", "{CGSize}@:"),
            ("setEnabled:", "v@:B"),
            ("isEnabled", "B@:"),
            ("setAttributedText:", "v@:@"),
            ("attributedText", "@@:"),
            ("setAdjustsFontSizeToFitWidth:", "v@:B"),
            ("adjustsFontSizeToFitWidth", "B@:"),
            ("setMinimumScaleFactor:", "v@:d"),
            ("minimumScaleFactor", "d@:"),
            ("setPreferredMaxLayoutWidth:", "v@:d"),
            ("preferredMaxLayoutWidth", "d@:"),
            ("setBaselineAdjustment:", "v@:q"),
            ("baselineAdjustment", "q@:"),
            ("setAllowsDefaultTighteningForTruncation:", "v@:B"),
            ("allowsDefaultTighteningForTruncation", "B@:"),
            ("textRectForBounds:limitedToNumberOfLines:", "{CGRect}@:{CGRect}q"),
            ("drawTextInRect:", "v@:{CGRect}"),
            ("setAdjustsFontForContentSizeCategory:", "v@:B"),
            ("adjustsFontForContentSizeCategory", "B@:"),
        ],
        "UIImageView" => vec![
            ("initWithImage:", "@@:@"),
            ("initWithImage:highlightedImage:", "@@:@@"),
            ("setImage:", "v@:@"),
            ("image", "@@:"),
            ("setHighlightedImage:", "v@:@"),
            ("highlightedImage", "@@:"),
            ("setHighlighted:", "v@:B"),
            ("isHighlighted", "B@:"),
            ("setAnimationImages:", "v@:@"),
            ("animationImages", "@@:"),
            ("setHighlightedAnimationImages:", "v@:@"),
            ("highlightedAnimationImages", "@@:"),
            ("setAnimationDuration:", "v@:d"),
            ("animationDuration", "d@:"),
            ("setAnimationRepeatCount:", "v@:q"),
            ("animationRepeatCount", "q@:"),
            ("startAnimating", "v@:"),
            ("stopAnimating", "v@:"),
            ("isAnimating", "B@:"),
            ("setAdjustsImageSizeForAccessibilityContentSizeCategory:", "v@:B"),
            ("adjustsImageSizeForAccessibilityContentSizeCategory", "B@:"),
        ],
        "NSTextStorage" => vec![
            ("layoutManagers", "@@:"),
            ("addLayoutManager:", "v@:@"),
            ("removeLayoutManager:", "v@:@"),
            ("edited:range:changeInLength:", "v@:Q{NSRange=QQ}q"),
            ("processEditing", "v@:"),
            ("invalidateAttributesInRange:", "v@:{NSRange}"),
            ("ensureAttributesAreFixedInRange:", "v@:{NSRange}"),
            ("fixesAttributesLazily", "B@:"),
            ("setFixesAttributesLazily:", "v@:B"),
            ("beginEditing", "v@:"),
            ("endEditing", "v@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
        ],
        "NSLayoutManager" => vec![
            ("textStorage", "@@:"),
            ("setTextStorage:", "v@:@"),
            ("textContainers", "@@:"),
            ("addTextContainer:", "v@:@"),
            ("removeTextContainerAtIndex:", "v@:q"),
            ("insertTextContainer:atIndex:", "v@:@q"),
            ("textContainerChangedGeometry:", "v@:@"),
            ("usedRectForTextContainer:", "{CGRect}@:@"),
            ("invalidateLayoutForCharacterRange:actualCharacterRange:", "v@:{NSRange}^{NSRange}"),
            ("invalidateDisplayForCharacterRange:", "v@:{NSRange}"),
            ("ensureLayoutForCharacterRange:", "v@:{NSRange}"),
            ("ensureLayoutForTextContainer:", "v@:@"),
            ("ensureLayoutForBoundingRect:inTextContainer:", "v@:{CGRect}@"),
            ("ensureGlyphsForCharacterRange:", "v@:{NSRange}"),
            ("ensureGlyphsForGlyphRange:", "v@:{NSRange}"),
            ("glyphRangeForTextContainer:", "{NSRange}@:@"),
            ("characterRangeForGlyphRange:actualGlyphRange:", "{NSRange}@:{NSRange}^{NSRange}"),
            ("glyphRangeForCharacterRange:actualCharacterRange:", "{NSRange}@:{NSRange}^{NSRange}"),
            ("boundingRectForGlyphRange:inTextContainer:", "{CGRect}@:{NSRange}@"),
            ("boundingRectForCharacterRange:inTextContainer:", "{CGRect}@:{NSRange}@"),
            ("lineFragmentRectForGlyphAtIndex:effectiveRange:", "{CGRect}@:q^{NSRange}"),
            ("lineFragmentUsedRectForGlyphAtIndex:effectiveRange:", "{CGRect}@:q^{NSRange}"),
            ("extraLineFragmentRect", "{CGRect}@:"),
            ("extraLineFragmentUsedRect", "{CGRect}@:"),
            ("extraLineFragmentTextContainer", "@@:"),
            ("textContainerForGlyphAtIndex:effectiveRange:", "@@:q^{NSRange}"),
            ("textContainerForGlyphAtIndex:effectiveRange:withoutAdditionalLayout:", "@@:q^{NSRange}B"),
            ("glyphIndexForPoint:inTextContainer:", "q@:{CGPoint}@"),
            ("glyphIndexForPoint:inTextContainer:fractionOfDistanceThroughGlyph:", "q@:{CGPoint}@^d"),
            ("characterIndexForPoint:inTextContainer:fractionOfDistanceBetweenInsertionPoints:", "q@:{CGPoint}@^d"),
            ("fractionOfDistanceThroughGlyphForPoint:inTextContainer:", "d@:{CGPoint}@"),
            ("locationForGlyphAtIndex:", "{CGPoint}@:q"),
            ("numberOfGlyphs", "q@:"),
            ("showsInvisibleCharacters", "B@:"),
            ("setShowsInvisibleCharacters:", "v@:B"),
            ("showsControlCharacters", "B@:"),
            ("setShowsControlCharacters:", "v@:B"),
            ("usesFontLeading", "B@:"),
            ("setUsesFontLeading:", "v@:B"),
            ("hyphenationFactor", "f@:"),
            ("setHyphenationFactor:", "v@:f"),
            ("allowsNonContiguousLayout", "B@:"),
            ("setAllowsNonContiguousLayout:", "v@:B"),
            ("hasNonContiguousLayout", "B@:"),
            ("backgroundLayoutEnabled", "B@:"),
            ("setBackgroundLayoutEnabled:", "v@:B"),
            ("limitsLayoutForSuspiciousContents", "B@:"),
            ("setLimitsLayoutForSuspiciousContents:", "v@:B"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("drawBackgroundForGlyphRange:atPoint:", "v@:{NSRange}{CGPoint}"),
            ("drawGlyphsForGlyphRange:atPoint:", "v@:{NSRange}{CGPoint}"),
            ("fillBackgroundRectArray:count:forCharacterRange:color:", "v@:^vQ{NSRange}@"),
            ("drawStrikethroughForGlyphRange:strikethroughType:baselineOffset:lineFragmentRect:lineFragmentGlyphRange:containerOrigin:", "v@:{NSRange}qd{CGRect}{NSRange}{CGPoint}"),
            ("drawUnderlineForGlyphRange:underlineType:baselineOffset:lineFragmentRect:lineFragmentGlyphRange:containerOrigin:", "v@:{NSRange}qd{CGRect}{NSRange}{CGPoint}"),
        ],
        "NSTextContainer" => vec![
            ("initWithSize:", "@@:{CGSize}"),
            ("initWithCoder:", "@@:@"),
            ("setSize:", "v@:{CGSize}"),
            ("size", "{CGSize}@:"),
            ("setWidthTracksTextView:", "v@:B"),
            ("widthTracksTextView", "B@:"),
            ("setHeightTracksTextView:", "v@:B"),
            ("heightTracksTextView", "B@:"),
            ("setLineFragmentPadding:", "v@:d"),
            ("lineFragmentPadding", "d@:"),
            ("setMaximumNumberOfLines:", "v@:q"),
            ("maximumNumberOfLines", "q@:"),
            ("setLineBreakMode:", "v@:q"),
            ("lineBreakMode", "q@:"),
            ("layoutManager", "@@:"),
            ("setLayoutManager:", "v@:@"),
            ("textView", "@@:"),
            ("setTextView:", "v@:@"),
            ("setExclusionPaths:", "v@:@"),
            ("exclusionPaths", "@@:"),
            ("lineFragmentRectForProposedRect:atIndex:writingDirection:remainingRect:", "{CGRect}@:{CGRect}qQ^{CGRect}"),
            ("isSimpleRectangularTextContainer", "B@:"),
        ],
        "NSTextContentStorage" => vec![
            ("textLayoutManagers", "@@:"),
            ("addTextLayoutManager:", "v@:@"),
            ("removeTextLayoutManager:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("textStorage", "@@:"),
            ("setTextStorage:", "v@:@"),
            ("automaticallySynchronizesToBackingStore", "B@:"),
            ("setAutomaticallySynchronizesToBackingStore:", "v@:B"),
            ("synchronizeToBackingStore:", "v@:@"),
            ("performEditingTransaction:", "v@:@"),
        ],
        "NSTextLayoutManager" => vec![
            ("textContentStorage", "@@:"),
            ("setTextContentStorage:", "v@:@"),
            ("textContainer", "@@:"),
            ("setTextContainer:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("usageBoundsForTextContainer", "{CGRect}@:"),
            ("ensureLayoutForRange:", "v@:@"),
            ("ensureLayoutForBounds:", "v@:{CGRect}"),
            ("invalidateLayoutForRange:", "v@:@"),
            ("invalidateLayoutForLocation:", "v@:@"),
            ("textLayoutFragmentForLocation:", "@@:@"),
            ("textLayoutFragmentForPoint:", "@@:{CGPoint}"),
            ("enumerateTextLayoutFragmentsFromLocation:options:usingBlock:", "v@:@Q@"),
            ("renderingSurfaceBounds", "{CGRect}@:"),
            ("limitsLayoutForSuspiciousContents", "B@:"),
            ("setLimitsLayoutForSuspiciousContents:", "v@:B"),
            ("textViewportLayoutController", "@@:"),
            ("replaceContentsInRange:withTextElements:", "v@:@@"),
        ],
        "NSTextRange" => vec![
            ("initWithLocation:endLocation:", "@@:@@"),
            ("location", "@@:"),
            ("endLocation", "@@:"),
            ("isEmpty", "B@:"),
            ("containsLocation:", "B@:@"),
            ("intersectsWithTextRange:", "B@:@"),
            ("containsRange:", "B@:@"),
            ("textRangeByIntersectingWithTextRange:", "@@:@"),
        ],
        "NSTextLocation" => vec![("compare:", "q@:@")],
        "NSTextParagraph" => vec![
            ("attributedString", "@@:"),
            ("paragraphStyle", "@@:"),
        ],
        "NSTextList" => vec![
            ("initWithMarkerFormat:options:", "@@:@Q"),
            ("markerFormat", "@@:"),
            ("listOptions", "Q@:"),
            ("startingItemNumber", "q@:"),
            ("setStartingItemNumber:", "v@:q"),
            ("markerForItemNumber:", "@@:q"),
        ],
        "NSTextBlock" => vec![
            ("backgroundColor", "@@:"),
            ("setBackgroundColor:", "v@:@"),
            ("contentWidth", "d@:"),
            ("setContentWidth:", "v@:d"),
            ("contentWidthValueType", "Q@:"),
            ("setContentWidthValueType:", "v@:Q"),
            ("valueForDimension:", "d@:Q"),
            ("setValue:type:forDimension:", "v@:dQQ"),
            ("widthForLayer:", "d@:Q"),
            ("setWidth:type:forLayer:", "v@:dQQ"),
        ],
        "NSTextTableBlock" => vec![
            ("initWithTable:startingRow:rowSpan:startingColumn:columnSpan:", "@@:@qqqq"),
            ("table", "@@:"),
            ("startingRow", "q@:"),
            ("rowSpan", "q@:"),
            ("startingColumn", "q@:"),
            ("columnSpan", "q@:"),
        ],
        "NSShadow" => vec![
            ("setShadowOffset:", "v@:{CGSize}"),
            ("shadowOffset", "{CGSize}@:"),
            ("setShadowBlurRadius:", "v@:d"),
            ("shadowBlurRadius", "d@:"),
            ("setShadowColor:", "v@:@"),
            ("shadowColor", "@@:"),
        ],
        "NSTextAttachment" => vec![
            ("initWithData:ofType:", "@@:@@"),
            ("initWithImage:", "@@:@"),
            ("initWithFileWrapper:", "@@:@"),
            ("image", "@@:"),
            ("setImage:", "v@:@"),
            ("bounds", "{CGRect}@:"),
            ("setBounds:", "v@:{CGRect}"),
            ("contents", "@@:"),
            ("setContents:", "v@:@"),
            ("fileType", "@@:"),
            ("setFileType:", "v@:@"),
            ("fileWrapper", "@@:"),
            ("setFileWrapper:", "v@:@"),
            ("imageForBounds:textContainer:characterIndex:", "@@:{CGRect}@q"),
        ],
        "NSTextLayoutFragment" => vec![
            ("layoutFragmentFrame", "{CGRect}@:"),
            ("renderingSurfaceBounds", "{CGRect}@:"),
            ("textElement", "@@:"),
            ("textLineFragments", "@@:"),
            ("state", "q@:"),
            ("drawAtPoint:inContext:", "v@:{CGPoint}^v"),
            ("rangeInElement", "@@:"),
            ("textAttachmentViewProviderForLocation:create:", "@@:@B"),
        ],
        "NSTextLineFragment" => vec![
            ("attributedString", "@@:"),
            ("glyphOrigin", "{CGPoint}@:"),
            ("typographicBounds", "{CGRect}@:"),
            ("characterRange", "@@:"),
            ("drawAtPoint:inContext:", "v@:{CGPoint}^v"),
            ("isTruncated", "B@:"),
        ],
        "NSTextViewportLayoutController" => vec![
            ("viewportBounds", "{CGRect}@:"),
            ("setViewportBounds:", "v@:{CGRect}"),
            ("textLayoutManager", "@@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("relayoutViewport", "v@:"),
            ("layoutViewport", "v@:"),
            ("viewportRange", "@@:"),
            ("adjustViewportByVerticalOffset:", "v@:d"),
        ],
        _ => vec![],
    }
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

/// The text style base sizes at the large content size
/// category: (points, weight).
fn text_style_metrics(style: &str) -> Option<(f32, f32)> {
    let normalized = style
        .strip_prefix("UICTFontTextStyle")
        .unwrap_or(style)
        .to_ascii_lowercase();
    let pair = match normalized.as_str() {
        "largetitle" => (34.0, 0.0),
        "title1" => (28.0, 0.0),
        "title2" => (22.0, 0.0),
        "title3" => (20.0, 0.0),
        "headline" => (17.0, 0.3),
        "subheadline" => (15.0, 0.0),
        "body" => (17.0, 0.0),
        "callout" => (16.0, 0.0),
        "footnote" => (13.0, 0.0),
        "caption1" => (12.0, 0.0),
        "caption2" => (11.0, 0.0),
        _ => return None,
    };
    Some(pair)
}

/// Dynamic Type scale for a content size category.
fn content_size_scale(category: &str) -> f32 {
    let normalized = category
        .strip_prefix("UICTContentSizeCategory")
        .unwrap_or(category)
        .to_ascii_lowercase();
    match normalized.as_str() {
        "extrasmall" | "xs" => 0.82,
        "small" | "s" => 0.88,
        "medium" | "m" => 0.94,
        "large" | "l" => 1.0,
        "extralarge" | "xl" => 1.12,
        "extraextralarge" | "xxl" => 1.24,
        "extraextraextralarge" | "xxxl" => 1.35,
        "accessibilitymedium" => 1.6,
        "accessibilitylarge" => 1.9,
        "accessibilityextralarge" => 2.2,
        "accessibilityextraextralarge" => 2.5,
        "accessibilityextraextraextralarge" => 2.8,
        _ => 1.0,
    }
}

/// Weight for a font-name style suffix.
fn style_suffix_weight(suffix: &str) -> f32 {
    let lower = suffix.to_ascii_lowercase();
    if lower.contains("black") || lower.contains("heavy") {
        0.62
    } else if lower.contains("bold") {
        0.4
    } else if lower.contains("semibold") || lower.contains("demibold") {
        0.3
    } else if lower.contains("medium") {
        0.23
    } else if lower.contains("light") {
        -0.4
    } else if lower.contains("thin") {
        -0.6
    } else if lower.contains("ultralight") {
        -0.8
    } else {
        0.0
    }
}

impl UIKitRuntime {
    /// Look up a font by handle.
    pub fn font_for(&self, handle: u64) -> Option<CGFont> {
        self.fonts.get(&handle).cloned()
    }

    /// Resolve a font name to a real font, or None (nil) for
    /// unknown names.
    pub fn font_named(&self, name: &str, size: f32) -> Option<CGFont> {
        // Bundle fonts first.
        if let Some(font) = self.wave2.bundle_fonts.get(name) {
            let mut font = font.clone();
            font.size = size;
            return Some(font);
        }
        let stem = name.rsplit('/').next().unwrap_or(name);
        if let Some(font) = self.wave2.bundle_fonts.get(stem) {
            let mut font = font.clone();
            font.size = size;
            return Some(font);
        }
        let lower = name.to_ascii_lowercase();
        let italic = lower.contains("italic") || lower.contains("oblique");
        let weight = style_suffix_weight(&lower);
        let mono = lower.contains("mono")
            || lower.contains("courier")
            || lower.contains("menlo")
            || lower.contains("consolas");
        let known = [
            ".sfui", ".sfnstext", ".sfnsdisplay", "sfpro", "sfcompact", "sfsymbol",
            "helvetica", "arial", "timesnewroman", "times", "georgia", "verdana",
            "courier", "menlo", "consolas", "futura", "avenir", "noto", "roboto",
            "system", "sansserif", "serif", "monospace",
        ];
        let squashed: String = lower.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
        if !known.iter().any(|k| squashed.contains(k)) {
            return None;
        }
        Some(CGFont::styled(name, size, weight, italic, mono, false))
    }

    /// The preferred font for a text style at the current
    /// content size category.
    pub fn preferred_font(&self, style: &str) -> CGFont {
        let (base, weight) = text_style_metrics(style).unwrap_or((17.0, 0.0));
        let category = self.trait_collection.preferred_content_size_category.clone();
        let size = base * content_size_scale(&category);
        CGFont::styled(".SFUI-Regular", size, weight, false, false, false)
    }

    /// Register a dynamic color with a dark variant.
    pub fn register_dynamic_color(&mut self, light: CGColor, dark: CGColor) -> u64 {
        let handle = self.register_color(light);
        self.wave2.color_ext.insert(
            handle,
            ColorExt {
                dark: Some(dark),
                space: 0,
                pattern_image: 0,
                dynamic_block: 0,
            },
        );
        handle
    }

    /// Register an image, returning its handle.
    pub fn register_image(&mut self, state: ImageState) -> u64 {
        let handle = self.alloc_aux("UIImage");
        self.wave2.images.insert(handle, state);
        handle
    }

    /// An image from encoded bytes.
    pub fn image_from_data(&mut self, data: &[u8], scale: f32) -> Option<u64> {
        let image = coregraphics::CGImage::from_bytes(data).ok()?;
        Some(self.register_image(ImageState {
            image,
            scale: if scale > 0.0 { scale } else { 1.0 },
            orientation: 0,
            rendering_mode: 0,
            cap_insets: (0.0, 0.0, 0.0, 0.0),
            resizing_mode: 0,
            alignment_insets: (0.0, 0.0, 0.0, 0.0),
            symbol: None,
            tint: None,
            name: String::new(),
        }))
    }

    /// An image from the app bundle by name.
    pub fn image_named(&mut self, name: &str) -> Option<u64> {
        if let Some(handle) = self.wave2.image_cache.get(name) {
            return Some(*handle);
        }
        let (base, ext) = match name.rsplit_once('.') {
            Some((base, ext)) if ext.len() <= 4 && !ext.contains('/') => (base.to_string(), Some(ext.to_string())),
            _ => (name.to_string(), None),
        };
        let extensions: Vec<String> = match &ext {
            Some(ext) => vec![ext.clone()],
            None => vec!["png".into(), "jpg".into(), "jpeg".into(), "gif".into()],
        };
        // Screen scale 2: prefer @2x, then @3x, then plain.
        for suffix in ["@2x", "@3x", ""] {
            let scale = match suffix {
                "@2x" => 2.0,
                "@3x" => 3.0,
                _ => 1.0,
            };
            for ext in &extensions {
                let candidate = format!("{base}{suffix}.{ext}");
                if let Some(bytes) = self.wave2.bundle_files.get(&candidate).cloned() {
                    if let Some(handle) = self.image_from_data(&bytes, scale) {
                        if let Some(state) = self.wave2.images.get_mut(&handle) {
                            state.name = name.to_string();
                        }
                        self.wave2.image_cache.insert(name.to_string(), handle);
                        return Some(handle);
                    }
                }
            }
        }
        // Extensionless exact name.
        if let Some(bytes) = self.wave2.bundle_files.get(name).cloned() {
            if let Some(handle) = self.image_from_data(&bytes, 1.0) {
                self.wave2.image_cache.insert(name.to_string(), handle);
                return Some(handle);
            }
        }
        None
    }

    /// An SF Symbol image for a name and configuration.
    pub fn system_image(&mut self, name: &str, config: SymbolConfig) -> Option<u64> {
        let point_size = if config.point_size > 0.0 {
            config.point_size
        } else if config.font_handle != 0 {
            self.font_for(config.font_handle).map(|f| f.size).unwrap_or(17.0)
        } else if !config.text_style.is_empty() {
            self.preferred_font(&config.text_style).size
        } else {
            17.0
        };
        let scale_factor = match config.scale {
            1 => 0.75,
            3 => 1.25,
            _ => 1.0,
        };
        let point_size = point_size * scale_factor;
        let key = (
            name.to_string(),
            (point_size * 10.0) as i32,
            (config.weight * 100.0) as i32,
        );
        if let Some(handle) = self.wave2.symbol_cache.get(&key) {
            return Some(*handle);
        }
        let image = render_symbol(name, point_size, config.weight)?;
        let handle = self.register_image(ImageState {
            image,
            scale: 3.0,
            orientation: 0,
            rendering_mode: 2,
            cap_insets: (0.0, 0.0, 0.0, 0.0),
            resizing_mode: 0,
            alignment_insets: (0.0, 0.0, 0.0, 0.0),
            symbol: Some(SymbolSpec {
                name: name.to_string(),
                point_size,
                weight: config.weight,
                scale: config.scale,
            }),
            tint: None,
            name: name.to_string(),
        });
        self.wave2.symbol_cache.insert(key, handle);
        Some(handle)
    }

    /// Set the bundle files (bridge wiring) and register
    /// bundle fonts.
    pub fn set_bundle_files(&mut self, files: HashMap<String, Vec<u8>>) {
        for (name, bytes) in &files {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".ttf") || lower.ends_with(".otf") {
                let stem = name
                        .rsplit('/')
                        .next()
                        .unwrap_or(name)
                        .rsplit_once('.')
                        .map(|(s, _)| s.to_string())
                        .unwrap_or_else(|| name.clone());
                if let Ok(font) = CGFont::from_bytes(&stem, 17.0, bytes) {
                    self.wave2.bundle_fonts.insert(stem, font.clone());
                    self.wave2.bundle_fonts.insert(font.name.clone(), font);
                }
            }
        }
        self.wave2.bundle_files = files;
        self.wave2.image_cache.clear();
    }

    /// The default symbol configuration.
    pub fn default_symbol_config(&self) -> SymbolConfig {
        SymbolConfig {
            point_size: 17.0,
            weight: 0.0,
            scale: 2,
            font_handle: 0,
            text_style: String::new(),
        }
    }
}

/// HSV to RGB conversion.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h.floor() as i32;
    let f = h - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}


/// A system color by selector: (light, dark).
fn system_color(selector: &str) -> Option<(CGColor, CGColor)> {
    let rgb = |r: u8, g: u8, b: u8| CGColor::rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let rgba = |r: u8, g: u8, b: u8, a: f32| CGColor::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a);
    let pair = match selector {
        "labelColor" => (rgb(0, 0, 0), rgb(255, 255, 255)),
        "secondaryLabelColor" => (rgba(0, 0, 0, 0.6), rgba(255, 255, 255, 0.6)),
        "tertiaryLabelColor" => (rgba(0, 0, 0, 0.3), rgba(255, 255, 255, 0.3)),
        "quaternaryLabelColor" => (rgba(0, 0, 0, 0.18), rgba(255, 255, 255, 0.18)),
        "placeholderTextColor" => (rgba(60, 60, 67, 0.3), rgba(235, 235, 245, 0.3)),
        "separatorColor" => (rgba(60, 60, 67, 0.29), rgba(84, 84, 88, 0.6)),
        "opaqueSeparatorColor" => (rgb(198, 198, 200), rgb(56, 56, 58)),
        "linkColor" => (rgb(0, 122, 255), rgb(10, 132, 255)),
        "systemBackgroundColor" => (rgb(255, 255, 255), rgb(0, 0, 0)),
        "secondarySystemBackgroundColor" => (rgb(242, 242, 247), rgb(28, 28, 30)),
        "tertiarySystemBackgroundColor" => (rgb(255, 255, 255), rgb(44, 44, 46)),
        "systemGroupedBackgroundColor" => (rgb(242, 242, 247), rgb(0, 0, 0)),
        "secondarySystemGroupedBackgroundColor" => (rgb(255, 255, 255), rgb(28, 28, 30)),
        "tertiarySystemGroupedBackgroundColor" => (rgb(242, 242, 247), rgb(44, 44, 46)),
        "systemBlueColor" => (rgb(0, 122, 255), rgb(10, 132, 255)),
        "systemGreenColor" => (rgb(52, 199, 89), rgb(48, 209, 88)),
        "systemIndigoColor" => (rgb(88, 86, 214), rgb(94, 92, 230)),
        "systemOrangeColor" => (rgb(255, 149, 0), rgb(255, 159, 10)),
        "systemPinkColor" => (rgb(255, 45, 85), rgb(255, 55, 95)),
        "systemPurpleColor" => (rgb(175, 82, 222), rgb(191, 90, 242)),
        "systemRedColor" => (rgb(255, 59, 48), rgb(255, 69, 58)),
        "systemTealColor" => (rgb(90, 200, 250), rgb(100, 210, 255)),
        "systemYellowColor" => (rgb(255, 204, 0), rgb(255, 214, 10)),
        "systemMintColor" => (rgb(0, 199, 190), rgb(102, 212, 207)),
        "systemCyanColor" => (rgb(50, 173, 230), rgb(100, 210, 255)),
        "systemGrayColor" => (rgb(142, 142, 147), rgb(142, 142, 147)),
        "systemGray2Color" => (rgb(174, 174, 178), rgb(99, 99, 102)),
        "systemGray3Color" => (rgb(199, 199, 204), rgb(72, 72, 74)),
        "systemGray4Color" => (rgb(209, 209, 214), rgb(58, 58, 60)),
        "systemGray5Color" => (rgb(229, 229, 234), rgb(44, 44, 46)),
        "systemGray6Color" => (rgb(242, 242, 247), rgb(28, 28, 30)),
        "systemFillColor" => (rgba(120, 120, 128, 0.2), rgba(120, 120, 128, 0.36)),
        "secondarySystemFillColor" => (rgba(120, 120, 128, 0.16), rgba(120, 120, 128, 0.32)),
        "tertiarySystemFillColor" => (rgba(118, 118, 128, 0.12), rgba(118, 118, 128, 0.24)),
        "quaternarySystemFillColor" => (rgba(116, 116, 128, 0.08), rgba(116, 116, 128, 0.18)),
        "lightTextColor" => (rgba(255, 255, 255, 0.6), rgba(255, 255, 255, 0.6)),
        "darkTextColor" => (rgba(0, 0, 0, 0.6), rgba(0, 0, 0, 0.6)),
        _ => return None,
    };
    Some(pair)
}

/// A named color by selector.
fn named_color(selector: &str) -> Option<CGColor> {
    let color = match selector {
        "blackColor" => CGColor::black(),
        "whiteColor" => CGColor::white(),
        "clearColor" => CGColor::clear(),
        "redColor" => CGColor::red(),
        "greenColor" => CGColor::green(),
        "blueColor" => CGColor::blue(),
        "cyanColor" => CGColor::rgb(0.0, 1.0, 1.0),
        "magentaColor" => CGColor::rgb(1.0, 0.0, 1.0),
        "yellowColor" => CGColor::rgb(1.0, 1.0, 0.0),
        "orangeColor" => CGColor::rgb(1.0, 0.5, 0.0),
        "purpleColor" => CGColor::rgb(0.5, 0.0, 0.5),
        "brownColor" => CGColor::rgb(0.6, 0.4, 0.2),
        "grayColor" => CGColor::rgb(0.5, 0.5, 0.5),
        "darkGrayColor" => CGColor::rgb(1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0),
        "lightGrayColor" => CGColor::rgb(0.667, 0.667, 0.667),
        _ => return None,
    };
    Some(color)
}

pub fn dispatch_class(
    rt: &mut UIKitRuntime,
    class: &str,
    selector: &str,
    args: &[DispatchArg],
) -> Option<Result<DispatchValue, UIKitError>> {
    match (class, selector) {
        ("UIFont", "systemFontOfSize:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Regular", size, 0.0, false, false, false)),
            ))
        })()),
        ("UIFont", "systemFontOfSize:weight:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            let weight = arg::number_at(args, 1, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Regular", size, weight, false, false, false)),
            ))
        })()),
        ("UIFont", "boldSystemFontOfSize:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Bold", size, 0.4, false, false, false)),
            ))
        })()),
        ("UIFont", "italicSystemFontOfSize:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Italic", size, 0.0, true, false, false)),
            ))
        })()),
        ("UIFont", "monospacedSystemFontOfSize:weight:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            let weight = arg::number_at(args, 1, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Mono", size, weight, false, true, false)),
            ))
        })()),
        ("UIFont", "monospacedDigitSystemFontOfSize:weight:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            let weight = arg::number_at(args, 1, selector)? as f32;
            Ok(DispatchValue::Object(
                rt.register_font(CGFont::styled(".SFUI-Regular", size, weight, false, false, true)),
            ))
        })()),
        ("UIFont", "fontWithName:size:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let size = arg::number_at(args, 1, selector)? as f32;
            match rt.font_named(&name, size) {
                Some(font) => Ok(DispatchValue::Object(rt.register_font(font))),
                None => Ok(DispatchValue::Object(0)),
            }
        })()),
        ("UIFont", "fontWithDescriptor:size:") => Some((|| {
            let descriptor = arg::object_at(args, 0, selector)?;
            let size = arg::number_at(args, 1, selector)? as f32;
            let font = font_from_descriptor(rt, descriptor, size);
            Ok(DispatchValue::Object(rt.register_font(font)))
        })()),
        ("UIFont", "preferredFontForTextStyle:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            Ok(DispatchValue::Object(rt.register_font(rt.preferred_font(&style))))
        })()),
        ("UIFont", "preferredFontForTextStyle:compatibleWithTraitCollection:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            let _traits = arg::object_at(args, 1, selector).unwrap_or(0);
            Ok(DispatchValue::Object(rt.register_font(rt.preferred_font(&style))))
        })()),
        ("UIFont", "labelFontSize") => Some(Ok(DispatchValue::Double(17.0))),
        ("UIFont", "buttonFontSize") => Some(Ok(DispatchValue::Double(18.0))),
        ("UIFont", "smallSystemFontSize") => Some(Ok(DispatchValue::Double(12.0))),
        ("UIFont", "systemFontSize") => Some(Ok(DispatchValue::Double(14.0))),
        ("UIFont", "familyNames") => Some((|| {
            let mut families: Vec<String> = vec![
                ".SFUI".into(),
                "Helvetica".into(),
                "Arial".into(),
                "Times New Roman".into(),
                "Georgia".into(),
                "Verdana".into(),
                "Courier New".into(),
                "Menlo".into(),
            ];
            for name in rt.wave2.bundle_fonts.keys() {
                if !families.contains(name) {
                    families.push(name.clone());
                }
            }
            Ok(DispatchValue::Texts(families))
        })()),
        ("UIFont", "fontNamesForFamilyName:") => Some((|| {
            let family = arg::text_at(args, 0, selector)?;
            let mut names = vec![family.clone()];
            for suffix in ["-Regular", "-Bold", "-Italic", "-Light", "-Semibold", "-Medium"] {
                names.push(format!("{family}{suffix}"));
            }
            Ok(DispatchValue::Texts(names))
        })()),
        ("UIFontDescriptor", "fontDescriptorWithFontAttributes:") => Some((|| {
            let attributes = arg::attrs_at(args, 0, selector).unwrap_or_default();
            let handle = rt.alloc_aux("UIFontDescriptor");
            rt.wave2.descriptors.insert(handle, descriptor_from_attributes(&attributes));
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIFontDescriptor", "fontDescriptorWithName:size:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let size = arg::number_at(args, 1, selector)? as f32;
            let handle = rt.alloc_aux("UIFontDescriptor");
            rt.wave2.descriptors.insert(
                handle,
                DescriptorState {
                    name,
                    size,
                    ..DescriptorState::default()
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIFontDescriptor", "preferredFontDescriptorWithTextStyle:")
        | ("UIFontDescriptor", "fontDescriptorWithTextStyle:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            let font = rt.preferred_font(&style);
            let handle = rt.alloc_aux("UIFontDescriptor");
            rt.wave2.descriptors.insert(
                handle,
                DescriptorState {
                    name: font.name.clone(),
                    size: font.size,
                    weight: font.weight,
                    ..DescriptorState::default()
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIFontDescriptor", "preferredFontDescriptorWithTextStyle:compatibleWithTraitCollection:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            let _traits = arg::object_at(args, 1, selector).unwrap_or(0);
            let font = rt.preferred_font(&style);
            let handle = rt.alloc_aux("UIFontDescriptor");
            rt.wave2.descriptors.insert(
                handle,
                DescriptorState {
                    name: font.name.clone(),
                    size: font.size,
                    weight: font.weight,
                    ..DescriptorState::default()
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIColor", "colorWithRed:green:blue:alpha:") | ("UIColor", "initWithRed:green:blue:alpha:") => Some((|| {
            let r = arg::number_at(args, 0, selector)? as f32;
            let g = arg::number_at(args, 1, selector)? as f32;
            let b = arg::number_at(args, 2, selector)? as f32;
            let a = arg::number_at(args, 3, selector)? as f32;
            Ok(DispatchValue::Object(rt.register_color(CGColor::new(r, g, b, a))))
        })()),
        ("UIColor", "colorWithWhite:alpha:") | ("UIColor", "initWithWhite:alpha:") => Some((|| {
            let white = arg::number_at(args, 0, selector)? as f32;
            let a = arg::number_at(args, 1, selector)? as f32;
            let handle = rt.register_color(CGColor::new(white, white, white, a));
            rt.wave2.color_ext.entry(handle).or_default().space = 2;
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIColor", "colorWithHue:saturation:brightness:alpha:") | ("UIColor", "initWithHue:saturation:brightness:alpha:") => Some((|| {
            let h = arg::number_at(args, 0, selector)? as f32;
            let s = arg::number_at(args, 1, selector)? as f32;
            let v = arg::number_at(args, 2, selector)? as f32;
            let a = arg::number_at(args, 3, selector)? as f32;
            let (r, g, b) = hsv_to_rgb(h, s, v);
            Ok(DispatchValue::Object(rt.register_color(CGColor::new(r, g, b, a))))
        })()),
        ("UIColor", "colorWithDisplayP3Red:green:blue:alpha:") | ("UIColor", "initWithDisplayP3Red:green:blue:alpha:") => Some((|| {
            let r = arg::number_at(args, 0, selector)? as f32;
            let g = arg::number_at(args, 1, selector)? as f32;
            let b = arg::number_at(args, 2, selector)? as f32;
            let a = arg::number_at(args, 3, selector)? as f32;
            let converted = coregraphics::CGColorSpace::DisplayP3.convert(CGColor::new(r, g, b, a), coregraphics::CGColorSpace::Srgb);
            let handle = rt.register_color(converted);
            rt.wave2.color_ext.entry(handle).or_default().space = 1;
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIColor", "colorWithCGColor:") | ("UIColor", "initWithCGColor:") => Some((|| {
            let handle = arg::object_at(args, 0, selector)?;
            match rt.colors.get(&handle).copied() {
                Some(color) => Ok(DispatchValue::Object(rt.register_color(color))),
                None => Ok(DispatchValue::Object(0)),
            }
        })()),
        ("UIColor", "colorWithPatternImage:") | ("UIColor", "initWithPatternImage:") => Some((|| {
            let image = arg::object_at(args, 0, selector)?;
            let handle = rt.register_color(CGColor::clear());
            rt.wave2.color_ext.entry(handle).or_default().pattern_image = image;
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIColor", "colorWithDynamicProvider:") | ("UIColor", "initWithDynamicProvider:") => Some((|| {
            let block = arg::object_at(args, 0, selector)?;
            // The bridge runs the provider for light and dark
            // and re-registers; until then the color is the
            // light resolution placeholder the bridge replaces.
            let handle = rt.register_color(CGColor::black());
            rt.wave2.color_ext.entry(handle).or_default().dynamic_block = block;
            rt.wave2.queue(Wave2Event::DynamicColor { color: handle, block });
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIColor", "colorWithColorSpace:components:") => Some((|| {
            let _space = arg::object_at(args, 0, selector)?;
            Ok(DispatchValue::Object(rt.register_color(CGColor::black())))
        })()),
        ("UIColor", _) if named_color(selector).is_some() => Some((|| {
            Ok(DispatchValue::Object(rt.register_color(named_color(selector).unwrap())))
        })()),
        ("UIColor", _) if system_color(selector).is_some() => Some((|| {
            let (light, dark) = system_color(selector).unwrap();
            Ok(DispatchValue::Object(rt.register_dynamic_color(light, dark)))
        })()),
        ("UIImage", "imageNamed:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            Ok(DispatchValue::Object(rt.image_named(&name).unwrap_or(0)))
        })()),
        ("UIImage", "imageNamed:inBundle:compatibleWithTraitCollection:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            Ok(DispatchValue::Object(rt.image_named(&name).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithData:") | ("UIImage", "initWithData:") => Some((|| {
            let data = arg::data_at(args, 0, selector)?;
            Ok(DispatchValue::Object(rt.image_from_data(&data, 1.0).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithData:scale:") | ("UIImage", "initWithData:scale:") => Some((|| {
            let data = arg::data_at(args, 0, selector)?;
            let scale = arg::number_at(args, 1, selector)? as f32;
            Ok(DispatchValue::Object(rt.image_from_data(&data, scale).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithContentsOfFile:") | ("UIImage", "initWithContentsOfFile:") => Some((|| {
            let path = arg::text_at(args, 0, selector)?;
            let data = arg::data_at(args, 0, selector).unwrap_or_default();
            let _ = path;
            Ok(DispatchValue::Object(rt.image_from_data(&data, 1.0).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithCGImage:") | ("UIImage", "initWithCGImage:") => Some((|| {
            let handle = arg::object_at(args, 0, selector)?;
            match rt.wave2.images.get(&handle).cloned() {
                Some(state) => Ok(DispatchValue::Object(rt.register_image(state))),
                None => Ok(DispatchValue::Object(0)),
            }
        })()),
        ("UIImage", "imageWithCGImage:scale:orientation:") | ("UIImage", "initWithCGImage:scale:orientation:") => Some((|| {
            let handle = arg::object_at(args, 0, selector)?;
            let scale = arg::number_at(args, 1, selector)? as f32;
            let orientation = arg::int_at(args, 2, selector)?;
            match rt.wave2.images.get(&handle).cloned() {
                Some(mut state) => {
                    state.scale = scale;
                    state.orientation = orientation;
                    Ok(DispatchValue::Object(rt.register_image(state)))
                }
                None => Ok(DispatchValue::Object(0)),
            }
        })()),
        ("UIImage", "systemImageNamed:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let config = rt.default_symbol_config();
            Ok(DispatchValue::Object(rt.system_image(&name, config).unwrap_or(0)))
        })()),
        ("UIImage", "systemImageNamed:withConfiguration:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let config_handle = arg::object_at(args, 1, selector).unwrap_or(0);
            let config = rt
                .wave2
                .symbol_configs
                .get(&config_handle)
                .cloned()
                .unwrap_or_else(|| rt.default_symbol_config());
            Ok(DispatchValue::Object(rt.system_image(&name, config).unwrap_or(0)))
        })()),
        ("UIImage", "systemImageNamed:compatibleWithTraitCollection:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let config = rt.default_symbol_config();
            Ok(DispatchValue::Object(rt.system_image(&name, config).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithSystemSymbolName:accessibilityDescription:")
        | ("UIImage", "initWithSystemSymbolName:accessibilityDescription:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let config = rt.default_symbol_config();
            Ok(DispatchValue::Object(rt.system_image(&name, config).unwrap_or(0)))
        })()),
        ("UIImage", "imageWithSystemSymbolName:variableValue:accessibilityDescription:")
        | ("UIImage", "initWithSystemSymbolName:variableValue:accessibilityDescription:") => Some((|| {
            let name = arg::text_at(args, 0, selector)?;
            let _value = arg::number_at(args, 1, selector).unwrap_or(1.0);
            let config = rt.default_symbol_config();
            Ok(DispatchValue::Object(rt.system_image(&name, config).unwrap_or(0)))
        })()),
        ("UIImage", "initWithSymbolImage:") => Some((|| {
            let handle = arg::object_at(args, 0, selector)?;
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithPointSize:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            Ok(DispatchValue::Object(symbol_config(rt, size, 0.0, 2)))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithPointSize:weight:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            let weight = arg::number_at(args, 1, selector)?;
            Ok(DispatchValue::Object(symbol_config(rt, size, weight, 2)))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithPointSize:weight:scale:") => Some((|| {
            let size = arg::number_at(args, 0, selector)? as f32;
            let weight = arg::number_at(args, 1, selector)?;
            let scale = arg::int_at(args, 2, selector)?;
            Ok(DispatchValue::Object(symbol_config(rt, size, weight, scale)))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithFont:") => Some((|| {
            let font = arg::object_at(args, 0, selector)?;
            let handle = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.wave2.symbol_configs.insert(
                handle,
                SymbolConfig {
                    point_size: 0.0,
                    weight: 0.0,
                    scale: 2,
                    font_handle: font,
                    text_style: String::new(),
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithFont:scale:") => Some((|| {
            let font = arg::object_at(args, 0, selector)?;
            let scale = arg::int_at(args, 1, selector)?;
            let handle = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.wave2.symbol_configs.insert(
                handle,
                SymbolConfig {
                    point_size: 0.0,
                    weight: 0.0,
                    scale,
                    font_handle: font,
                    text_style: String::new(),
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithScale:") => Some((|| {
            let scale = arg::int_at(args, 0, selector)?;
            Ok(DispatchValue::Object(symbol_config(rt, 17.0, 0.0, scale)))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithTextStyle:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            let handle = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.wave2.symbol_configs.insert(
                handle,
                SymbolConfig {
                    point_size: 0.0,
                    weight: 0.0,
                    scale: 2,
                    font_handle: 0,
                    text_style: style,
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithTextStyle:scale:") => Some((|| {
            let style = arg::text_at(args, 0, selector)?;
            let scale = arg::int_at(args, 1, selector)?;
            let handle = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.wave2.symbol_configs.insert(
                handle,
                SymbolConfig {
                    point_size: 0.0,
                    weight: 0.0,
                    scale,
                    font_handle: 0,
                    text_style: style,
                },
            );
            Ok(DispatchValue::Object(handle))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithWeight:") => Some((|| {
            let weight = arg::number_at(args, 0, selector)?;
            Ok(DispatchValue::Object(symbol_config(rt, 17.0, weight, 2)))
        })()),
        ("UIImageSymbolConfiguration", "configurationWithSymbolConfiguration:") => Some((|| {
            let other = arg::object_at(args, 0, selector)?;
            let config = rt
                .wave2
                .symbol_configs
                .get(&other)
                .cloned()
                .unwrap_or_else(|| rt.default_symbol_config());
            let handle = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.wave2.symbol_configs.insert(handle, config);
            Ok(DispatchValue::Object(handle))
        })()),
        _ => None,
    }
}

fn symbol_config(rt: &mut UIKitRuntime, point_size: f32, weight: f64, scale: i64) -> u64 {
    let handle = rt.alloc_aux("UIImageSymbolConfiguration");
    rt.wave2.symbol_configs.insert(
        handle,
        SymbolConfig {
            point_size,
            weight,
            scale,
            font_handle: 0,
            text_style: String::new(),
        },
    );
    handle
}

fn descriptor_from_attributes(attributes: &[(String, AttrValue)]) -> DescriptorState {
    let mut descriptor = DescriptorState::default();
    for (key, value) in attributes {
        match (key.as_str(), value) {
            ("UIFontDescriptorNameAttribute" | "NSFontNameAttribute", AttrValue::Text(name)) => {
                descriptor.name = name.clone();
            }
            ("UIFontDescriptorFamilyAttribute" | "NSFontFamilyAttribute", AttrValue::Text(family)) => {
                descriptor.family = family.clone();
            }
            ("UIFontDescriptorSizeAttribute" | "NSFontSizeAttribute", AttrValue::Number(size)) => {
                descriptor.size = *size as f32;
            }
            ("UIFontDescriptorTraitsAttribute" | "NSFontTraitsAttribute", AttrValue::Object(_)) => {}
            _ => {}
        }
    }
    descriptor.attributes = attributes.to_vec();
    descriptor
}

fn font_from_descriptor(rt: &UIKitRuntime, descriptor: u64, size: f32) -> CGFont {
    let state = rt
        .wave2
        .descriptors
        .get(&descriptor)
        .cloned()
        .unwrap_or_default();
    let size = if size > 0.0 {
        size
    } else if state.size > 0.0 {
        state.size
    } else {
        17.0
    };
    let name = if state.name.is_empty() {
        ".SFUI-Regular".to_string()
    } else {
        state.name.clone()
    };
    let mut font = rt
        .font_named(&name, size)
        .unwrap_or_else(|| CGFont::styled(&name, size, state.weight, state.italic, state.mono, state.mono_digits));
    font.weight = state.weight;
    font.italic = state.italic;
    font.mono = state.mono;
    font.mono_digits = state.mono_digits;
    font
}

pub fn dispatch_value(
    rt: &mut UIKitRuntime,
    _class: &str,
    selector: &str,
    object: u64,
    args: &[DispatchArg],
) -> Option<Result<DispatchValue, UIKitError>> {
    // UIFont instance methods.
    if let Some(font) = rt.fonts.get(&object).cloned() {
        return Some(match selector {
            "fontWithSize:" => (|| {
                let size = arg::number_at(args, 0, selector)? as f32;
                Ok(DispatchValue::Object(rt.register_font(font.with_size(size))))
            })(),
            "fontDescriptor" => (|| {
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(
                    handle,
                    DescriptorState {
                        name: font.name.clone(),
                        size: font.size,
                        weight: font.weight,
                        italic: font.italic,
                        mono: font.mono,
                        mono_digits: font.mono_digits,
                        ..DescriptorState::default()
                    },
                );
                Ok(DispatchValue::Object(handle))
            })(),
            "fontName" => Ok(DispatchValue::Text(font.name.clone())),
            "familyName" => Ok(DispatchValue::Text(
                font.name
                    .split('-')
                    .next()
                    .unwrap_or(&font.name)
                    .trim_start_matches('.')
                    .to_string(),
            )),
            "pointSize" => Ok(DispatchValue::Double(font.size as f64)),
            "ascender" => Ok(DispatchValue::Double(font.ascent() as f64)),
            "descender" => Ok(DispatchValue::Double(-font.descent() as f64)),
            "capHeight" => Ok(DispatchValue::Double(font.cap_height() as f64)),
            "xHeight" => Ok(DispatchValue::Double(font.x_height() as f64)),
            "lineHeight" => Ok(DispatchValue::Double(font.line_height() as f64)),
            "leading" => Ok(DispatchValue::Double(
                (font.line_height() - font.ascent() - font.descent()) as f64,
            )),
            "underlinePosition" => Ok(DispatchValue::Double(-0.1 * font.size as f64)),
            "underlineThickness" => Ok(DispatchValue::Double(0.05 * font.size as f64)),
            _ => return None,
        });
    }
    // UIFontDescriptor instance methods.
    if rt.wave2.descriptors.contains_key(&object) {
        return Some(match selector {
            "descriptorWithSize:" => (|| {
                let size = arg::number_at(args, 0, selector)? as f32;
                let mut state = rt.wave2.descriptors[&object].clone();
                state.size = size;
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "descriptorWithSymbolicTraits:" => (|| {
                let traits = arg::int_at(args, 0, selector)? as u64;
                let mut state = rt.wave2.descriptors[&object].clone();
                state.traits = traits;
                state.italic = traits & 1 != 0;
                if traits & 2 != 0 {
                    state.weight = 0.4;
                }
                state.mono = traits & (1 << 10) != 0;
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "descriptorWithFamily:" => (|| {
                let family = arg::text_at(args, 0, selector)?;
                let mut state = rt.wave2.descriptors[&object].clone();
                state.family = family;
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "descriptorWithFace:" => (|| {
                let face = arg::text_at(args, 0, selector)?;
                let mut state = rt.wave2.descriptors[&object].clone();
                state.name = face;
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "descriptorWithDesign:" => (|| {
                let _design = arg::text_at(args, 0, selector)?;
                let state = rt.wave2.descriptors[&object].clone();
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "descriptorByAddingAttributes:" => (|| {
                let attributes = arg::attrs_at(args, 0, selector).unwrap_or_default();
                let mut state = rt.wave2.descriptors[&object].clone();
                let added = descriptor_from_attributes(&attributes);
                if !added.name.is_empty() {
                    state.name = added.name;
                }
                if added.size > 0.0 {
                    state.size = added.size;
                }
                state.attributes.extend(attributes);
                let handle = rt.alloc_aux("UIFontDescriptor");
                rt.wave2.descriptors.insert(handle, state);
                Ok(DispatchValue::Object(handle))
            })(),
            "objectForKey:" => (|| {
                let key = arg::text_at(args, 0, selector)?;
                let state = rt.wave2.descriptors[&object].clone();
                for (attr_key, value) in &state.attributes {
                    if *attr_key == key {
                        return Ok(match value {
                            AttrValue::Text(t) => DispatchValue::Text(t.clone()),
                            AttrValue::Number(n) => DispatchValue::Double(*n),
                            AttrValue::Object(o) => DispatchValue::Object(*o),
                            AttrValue::Guest(g) => DispatchValue::Guest(*g),
                            AttrValue::Font(f) => DispatchValue::Object(rt.register_font(f.clone())),
                            AttrValue::Color(c) => DispatchValue::Object(rt.register_color(*c)),
                        });
                    }
                }
                Ok(DispatchValue::Object(0))
            })(),
            "pointSize" => Ok(DispatchValue::Double(rt.wave2.descriptors[&object].size as f64)),
            "symbolicTraits" => {
                let state = &rt.wave2.descriptors[&object];
                let mut traits = state.traits;
                if state.italic {
                    traits |= 1;
                }
                if state.weight >= 0.3 {
                    traits |= 2;
                }
                if state.mono {
                    traits |= 1 << 10;
                }
                Ok(DispatchValue::Int(traits))
            }
            "fontAttributes" => Ok(DispatchValue::Attrs(rt.wave2.descriptors[&object].attributes.clone())),
            "matchingFontDescriptorsWithMandatoryKeys:" => Ok(DispatchValue::Objects(vec![object])),
            "matchingFontDescriptorWithMandatoryKeys:" => Ok(DispatchValue::Object(object)),
            "postscriptName" => Ok(DispatchValue::Text(rt.wave2.descriptors[&object].name.clone())),
            "familyName" => {
                let state = &rt.wave2.descriptors[&object];
                if state.family.is_empty() {
                    Ok(DispatchValue::Text(state.name.clone()))
                } else {
                    Ok(DispatchValue::Text(state.family.clone()))
                }
            }
            "styleName" => Ok(DispatchValue::Text(String::new())),
            _ => return None,
        });
    }
    // UIColor instance methods.
    if rt.colors.contains_key(&object) {
        return Some(match selector {
            "colorWithAlphaComponent:" => (|| {
                let alpha = arg::number_at(args, 0, selector)? as f32;
                let color = rt.colors[&object].with_alpha(alpha);
                Ok(DispatchValue::Object(rt.register_color(color)))
            })(),
            "CGColor" => Ok(DispatchValue::Object(object)),
            "getRed:green:blue:alpha:" | "getWhite:alpha:" | "getHue:saturation:brightness:alpha:" => {
                let ext = rt.wave2.color_ext.get(&object).cloned().unwrap_or_default();
                if ext.pattern_image != 0 {
                    Ok(DispatchValue::Int(0))
                } else {
                    Ok(DispatchValue::Int(1))
                }
            }
            "resolvedColorWithTraitCollection:" => (|| {
                let _traits = arg::object_at(args, 0, selector).unwrap_or(0);
                let style = rt.effective_traits(ViewId(0)).style;
                let resolved = rt.resolve_color(object, style).unwrap_or(CGColor::black());
                Ok(DispatchValue::Object(rt.register_color(resolved)))
            })(),
            "isEqual:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let style = rt.effective_traits(ViewId(0)).style;
                let mine = rt.resolve_color(object, style);
                let theirs = rt.resolve_color(other, style);
                Ok(DispatchValue::Int((mine.is_some() && mine == theirs) as u64))
            })(),
            "setFill" | "setStroke" | "set" => (|| {
                let style = rt.effective_traits(ViewId(0)).style;
                if let Some(color) = rt.resolve_color(object, style) {
                    if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                        ctx.set_fill_color(color);
                        ctx.set_stroke_color(color);
                    }
                }
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    // UIImage instance methods.
    if let Some(state) = rt.wave2.images.get(&object).cloned() {
        return Some(match selector {
            "size" => Ok(DispatchValue::Size(image_point_size(&state))),
            "scale" => Ok(DispatchValue::Double(state.scale as f64)),
            "imageOrientation" => Ok(DispatchValue::Int(state.orientation as u64)),
            "renderingMode" => Ok(DispatchValue::Int(state.rendering_mode as u64)),
            "capInsets" => Ok(DispatchValue::Insets(
                state.cap_insets.0,
                state.cap_insets.1,
                state.cap_insets.2,
                state.cap_insets.3,
            )),
            "alignmentRectInsets" => Ok(DispatchValue::Insets(
                state.alignment_insets.0,
                state.alignment_insets.1,
                state.alignment_insets.2,
                state.alignment_insets.3,
            )),
            "CGImage" => Ok(DispatchValue::Object(object)),
            "withRenderingMode:" => (|| {
                let mode = arg::int_at(args, 0, selector)?;
                let mut copy = state.clone();
                copy.rendering_mode = mode;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "resizableImageWithCapInsets:" => (|| {
                let insets = arg::insets_at(args, 0, selector)?;
                let mut copy = state.clone();
                copy.cap_insets = insets;
                copy.resizing_mode = 1;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "resizableImageWithCapInsets:resizingMode:" => (|| {
                let insets = arg::insets_at(args, 0, selector)?;
                let mode = arg::int_at(args, 1, selector)?;
                let mut copy = state.clone();
                copy.cap_insets = insets;
                copy.resizing_mode = mode;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "imageWithAlignmentRectInsets:" => (|| {
                let insets = arg::insets_at(args, 0, selector)?;
                let mut copy = state.clone();
                copy.alignment_insets = insets;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "withTintColor:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let tint = rt.resolve_color(handle, rt.effective_traits(ViewId(0)).style).ok_or(UIKitError::UnknownObject(handle))?;
                let mut copy = state.clone();
                copy.tint = Some(tint);
                copy.rendering_mode = 1;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "withTintColor:renderingMode:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let mode = arg::int_at(args, 1, selector)?;
                let tint = rt.resolve_color(handle, rt.effective_traits(ViewId(0)).style).ok_or(UIKitError::UnknownObject(handle))?;
                let mut copy = state.clone();
                copy.tint = Some(tint);
                copy.rendering_mode = mode;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "applyingSymbolConfiguration:" | "withSymbolConfiguration:" | "withConfiguration:" => (|| {
                let config_handle = arg::object_at(args, 0, selector)?;
                let config = rt
                    .wave2
                    .symbol_configs
                    .get(&config_handle)
                    .cloned()
                    .unwrap_or_else(|| rt.default_symbol_config());
                match &state.symbol {
                    Some(symbol) => Ok(DispatchValue::Object(
                        rt.system_image(&symbol.name.clone(), config).unwrap_or(0),
                    )),
                    None => Ok(DispatchValue::Object(object)),
                }
            })(),
            "symbolConfiguration" => Ok(DispatchValue::Object(0)),
            "isSymbolImage" => Ok(DispatchValue::Int(state.symbol.is_some() as u64)),
            "hasBaseline" => Ok(DispatchValue::Int(0)),
            "baselineOffsetFromBottom" => Ok(DispatchValue::Double(0.0)),
            "imageWithBaselineOffsetFromBottom:" => Ok(DispatchValue::Object(object)),
            "drawAtPoint:" => (|| {
                let point = arg::point_at(args, 0, selector)?;
                let size = image_point_size(&state);
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    draw_image_into(ctx, &state, CGRect::new(point.x, point.y, size.width, size.height), None, 1.0);
                }
                Ok(DispatchValue::Void)
            })(),
            "drawAtPoint:blendMode:alpha:" => (|| {
                let point = arg::point_at(args, 0, selector)?;
                let _mode = arg::int_at(args, 1, selector)?;
                let alpha = arg::number_at(args, 2, selector)? as f32;
                let size = image_point_size(&state);
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    draw_image_into(ctx, &state, CGRect::new(point.x, point.y, size.width, size.height), None, alpha);
                }
                Ok(DispatchValue::Void)
            })(),
            "drawInRect:" => (|| {
                let rect = arg::rect_at(args, 0, selector)?;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    draw_image_into(ctx, &state, rect, None, 1.0);
                }
                Ok(DispatchValue::Void)
            })(),
            "drawInRect:blendMode:alpha:" => (|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let _mode = arg::int_at(args, 1, selector)?;
                let alpha = arg::number_at(args, 2, selector)? as f32;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    draw_image_into(ctx, &state, rect, None, alpha);
                }
                Ok(DispatchValue::Void)
            })(),
            "drawAsPatternInRect:" => (|| {
                let rect = arg::rect_at(args, 0, selector)?;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    let size = image_point_size(&state);
                    let mut y = rect.y();
                    while y < rect.max_y() {
                        let mut x = rect.x();
                        while x < rect.max_x() {
                            draw_image_into(ctx, &state, CGRect::new(x, y, size.width, size.height), None, 1.0);
                            x += size.width.max(1.0);
                        }
                        y += size.height.max(1.0);
                    }
                }
                Ok(DispatchValue::Void)
            })(),
            "flippedImage" => (|| {
                let mut copy = state.clone();
                copy.orientation = 4;
                Ok(DispatchValue::Object(rt.register_image(copy)))
            })(),
            "imageFlippedForRightToLeftLayoutDirection" => Ok(DispatchValue::Object(object)),
            _ => return None,
        });
    }
    // UIImageSymbolConfiguration instance methods.
    if rt.wave2.symbol_configs.contains_key(&object) {
        return Some(match selector {
            "configurationByApplyingConfiguration:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let mut config = rt.wave2.symbol_configs[&object].clone();
                if let Some(overlay) = rt.wave2.symbol_configs.get(&other) {
                    if overlay.point_size > 0.0 {
                        config.point_size = overlay.point_size;
                    }
                    if overlay.weight != 0.0 {
                        config.weight = overlay.weight;
                    }
                    if overlay.scale != 0 {
                        config.scale = overlay.scale;
                    }
                    if overlay.font_handle != 0 {
                        config.font_handle = overlay.font_handle;
                    }
                    if !overlay.text_style.is_empty() {
                        config.text_style = overlay.text_style.clone();
                    }
                }
                let handle = rt.alloc_aux("UIImageSymbolConfiguration");
                rt.wave2.symbol_configs.insert(handle, config);
                Ok(DispatchValue::Object(handle))
            })(),
            "pointSize" => Ok(DispatchValue::Double(rt.wave2.symbol_configs[&object].point_size as f64)),
            "weight" => Ok(DispatchValue::Double(rt.wave2.symbol_configs[&object].weight)),
            "scale" => Ok(DispatchValue::Int(rt.wave2.symbol_configs[&object].scale as u64)),
            "textStyle" => {
                let style = rt.wave2.symbol_configs[&object].text_style.clone();
                if style.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(style))
                }
            }
            "isEqual:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let mine = rt.wave2.symbol_configs.get(&object);
                let theirs = rt.wave2.symbol_configs.get(&other);
                let equal = match (mine, theirs) {
                    (Some(a), Some(b)) => {
                        a.point_size == b.point_size && a.weight == b.weight && a.scale == b.scale
                    }
                    _ => false,
                };
                Ok(DispatchValue::Int(equal as u64))
            })(),
            _ => return None,
        });
    }
    let view = ViewId(object as u32);
    // UILabel instance methods. Internal labels (cell text
    // labels, button title labels) carry label_ext state;
    // materialize the lib label model on first use.
    if !rt.labels.contains_key(&view)
        && (rt.wave2.label_ext.contains_key(&view)
            || rt.views.get(&view).map(|v| v.class_name.as_str()) == Some("UILabel"))
    {
        setup_view_state(rt, view, "UILabel");
    }
    if rt.labels.contains_key(&view) {
        return Some(match selector {
            "setText:" => (|| {
                let text = arg::text_at(args, 0, selector)?;
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.text = text;
                }
                rt.wave2.label_ext.entry(view).or_default().attributed = None;
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "text" => Ok(DispatchValue::Text(rt.labels[&view].text.clone())),
            "setFont:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let font = if handle == 0 {
                    CGFont::test_font(17.0)
                } else {
                    rt.font_for(handle).ok_or(UIKitError::UnknownObject(handle))?
                };
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.font = font;
                }
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "font" => (|| {
                let font = rt.labels[&view].font.clone();
                Ok(DispatchValue::Object(rt.register_font(font)))
            })(),
            "setTextColor:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let color = if handle == 0 {
                    CGColor::black()
                } else {
                    rt.resolve_color(handle, rt.effective_traits(view).style).ok_or(UIKitError::UnknownObject(handle))?
                };
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.text_color = color;
                }
                Ok(DispatchValue::Void)
            })(),
            "textColor" => Ok(DispatchValue::Object(rt.register_color(rt.labels[&view].text_color))),
            "setTextAlignment:" => (|| {
                let alignment = arg::int_at(args, 0, selector)?;
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.text_alignment = alignment as i32;
                }
                Ok(DispatchValue::Void)
            })(),
            "textAlignment" => Ok(DispatchValue::Int(rt.labels[&view].text_alignment as u64)),
            "setNumberOfLines:" => (|| {
                let lines = arg::int_at(args, 0, selector)?;
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.number_of_lines = lines as i32;
                }
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "numberOfLines" => Ok(DispatchValue::Int(rt.labels[&view].number_of_lines as u64)),
            "setLineBreakMode:" => (|| {
                let mode = arg::int_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().line_break_mode = mode;
                Ok(DispatchValue::Void)
            })(),
            "lineBreakMode" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.line_break_mode).unwrap_or(4) as u64,
            )),
            "setHighlighted:" => (|| {
                let highlighted = arg::bool_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().highlighted = highlighted;
                Ok(DispatchValue::Void)
            })(),
            "isHighlighted" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.highlighted).unwrap_or(false) as u64,
            )),
            "setHighlightedTextColor:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let color = if handle == 0 {
                    None
                } else {
                    Some(rt.resolve_color(handle, rt.effective_traits(view).style).ok_or(UIKitError::UnknownObject(handle))?)
                };
                rt.wave2.label_ext.entry(view).or_default().highlighted_text_color = color;
                Ok(DispatchValue::Void)
            })(),
            "highlightedTextColor" => (|| {
                match rt.wave2.label_ext.get(&view).and_then(|e| e.highlighted_text_color) {
                    Some(color) => Ok(DispatchValue::Object(rt.register_color(color))),
                    None => Ok(DispatchValue::Object(0)),
                }
            })(),
            "setShadowColor:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let color = if handle == 0 {
                    None
                } else {
                    Some(rt.resolve_color(handle, rt.effective_traits(view).style).ok_or(UIKitError::UnknownObject(handle))?)
                };
                rt.wave2.label_ext.entry(view).or_default().shadow_color = color;
                Ok(DispatchValue::Void)
            })(),
            "shadowColor" => (|| {
                match rt.wave2.label_ext.get(&view).and_then(|e| e.shadow_color) {
                    Some(color) => Ok(DispatchValue::Object(rt.register_color(color))),
                    None => Ok(DispatchValue::Object(0)),
                }
            })(),
            "setShadowOffset:" => (|| {
                let size = arg::size_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().shadow_offset = (size.width, size.height);
                Ok(DispatchValue::Void)
            })(),
            "shadowOffset" => {
                let offset = rt.wave2.label_ext.get(&view).map(|e| e.shadow_offset).unwrap_or((0.0, -1.0));
                Ok(DispatchValue::Size(CGSize::new(offset.0, offset.1)))
            }
            "setEnabled:" => (|| {
                let enabled = arg::bool_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().enabled = enabled;
                Ok(DispatchValue::Void)
            })(),
            "isEnabled" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.enabled).unwrap_or(true) as u64,
            )),
            "setAttributedText:" => (|| {
                let runs = arg::attributed_at(args, 0, selector)?;
                let text: String = runs.iter().map(|r| r.text.clone()).collect();
                if let Some(label) = rt.labels.get_mut(&view) {
                    label.text = text;
                }
                rt.wave2.label_ext.entry(view).or_default().attributed = Some(runs);
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "attributedText" => {
                let ext = rt.wave2.label_ext.get(&view).cloned().unwrap_or_default();
                let runs = ext.attributed.unwrap_or_else(|| {
                    vec![AttrRun {
                        text: rt.labels[&view].text.clone(),
                        font: Some(rt.labels[&view].font.clone()),
                        color: Some(rt.labels[&view].text_color),
                    }]
                });
                Ok(DispatchValue::Attributed(runs))
            }
            "setAdjustsFontSizeToFitWidth:" => (|| {
                let adjusts = arg::bool_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().adjusts_font_size = adjusts;
                Ok(DispatchValue::Void)
            })(),
            "adjustsFontSizeToFitWidth" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.adjusts_font_size).unwrap_or(false) as u64,
            )),
            "setMinimumScaleFactor:" => (|| {
                let factor = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.label_ext.entry(view).or_default().minimum_scale_factor = factor;
                Ok(DispatchValue::Void)
            })(),
            "minimumScaleFactor" => Ok(DispatchValue::Double(
                rt.wave2.label_ext.get(&view).map(|e| e.minimum_scale_factor).unwrap_or(0.0) as f64,
            )),
            "setPreferredMaxLayoutWidth:" => (|| {
                let width = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.label_ext.entry(view).or_default().preferred_max_layout_width = width;
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "preferredMaxLayoutWidth" => Ok(DispatchValue::Double(
                rt.wave2.label_ext.get(&view).map(|e| e.preferred_max_layout_width).unwrap_or(0.0) as f64,
            )),
            "setBaselineAdjustment:" => (|| {
                let adjustment = arg::int_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().baseline_adjustment = adjustment;
                Ok(DispatchValue::Void)
            })(),
            "baselineAdjustment" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.baseline_adjustment).unwrap_or(0) as u64,
            )),
            "setAllowsDefaultTighteningForTruncation:" => (|| {
                let allows = arg::bool_at(args, 0, selector)?;
                rt.wave2.label_ext.entry(view).or_default().allows_tightening = allows;
                Ok(DispatchValue::Void)
            })(),
            "allowsDefaultTighteningForTruncation" => Ok(DispatchValue::Int(
                rt.wave2.label_ext.get(&view).map(|e| e.allows_tightening).unwrap_or(false) as u64,
            )),
            "textRectForBounds:limitedToNumberOfLines:" => (|| {
                let bounds = arg::rect_at(args, 0, selector)?;
                let _lines = arg::int_at(args, 1, selector)?;
                let label = rt.labels[&view].clone();
                let ext = rt.wave2.label_ext.get(&view).cloned().unwrap_or_default();
                let layout = layout_label_text(rt, &label, &ext, bounds.width());
                Ok(DispatchValue::Rect(CGRect::new(
                    bounds.x() + (bounds.width() - layout.width) / 2.0,
                    bounds.y() + (bounds.height() - layout.height) / 2.0,
                    layout.width,
                    layout.height,
                )))
            })(),
            "drawTextInRect:" => (|| {
                let rect = arg::rect_at(args, 0, selector)?;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    let mut ctx = ctx.clone();
                    let label = rt.labels[&view].clone();
                    let ext = rt.wave2.label_ext.get(&view).cloned().unwrap_or_default();
                    draw_label_into(rt, &label, &ext, &mut ctx, rect, 1.0);
                    if let Some(top) = rt.wave2.graphics_stack.last_mut() {
                        *top = ctx;
                    }
                }
                Ok(DispatchValue::Void)
            })(),
            "setAdjustsFontForContentSizeCategory:" => (|| {
                let _adjusts = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "adjustsFontForContentSizeCategory" => Ok(DispatchValue::Int(0)),
            _ => return None,
        });
    }
    // UIImageView instance methods.
    if rt.wave2.image_view_ext.contains_key(&view) || _class == "UIImageView" {
        return Some(match selector {
            "initWithImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().image = image;
                if let Some(state) = rt.wave2.images.get(&image) {
                    let size = image_point_size(state);
                    if let Some(v) = rt.views.get_mut(&view) {
                        v.set_frame(CGRect::new(0.0, 0.0, size.width, size.height));
                    }
                }
                Ok(DispatchValue::Object(object))
            })(),
            "initWithImage:highlightedImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                let highlighted = arg::object_at(args, 1, selector)?;
                let ext = rt.wave2.image_view_ext.entry(view).or_default();
                ext.image = image;
                ext.highlighted_image = highlighted;
                Ok(DispatchValue::Object(object))
            })(),
            "setImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().image = image;
                rt.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })(),
            "image" => Ok(DispatchValue::Object(
                rt.wave2.image_view_ext.get(&view).map(|e| e.image).unwrap_or(0),
            )),
            "setHighlightedImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().highlighted_image = image;
                Ok(DispatchValue::Void)
            })(),
            "highlightedImage" => Ok(DispatchValue::Object(
                rt.wave2.image_view_ext.get(&view).map(|e| e.highlighted_image).unwrap_or(0),
            )),
            "setHighlighted:" => (|| {
                let highlighted = arg::bool_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().highlighted = highlighted;
                Ok(DispatchValue::Void)
            })(),
            "isHighlighted" => Ok(DispatchValue::Int(
                rt.wave2.image_view_ext.get(&view).map(|e| e.highlighted).unwrap_or(false) as u64,
            )),
            "setAnimationImages:" => (|| {
                let images = arg::objects_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().animation_images = images;
                Ok(DispatchValue::Void)
            })(),
            "animationImages" => Ok(DispatchValue::Objects(
                rt.wave2.image_view_ext.get(&view).map(|e| e.animation_images.clone()).unwrap_or_default(),
            )),
            "setHighlightedAnimationImages:" => (|| {
                let images = arg::objects_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().highlighted_animation_images = images;
                Ok(DispatchValue::Void)
            })(),
            "highlightedAnimationImages" => Ok(DispatchValue::Objects(
                rt.wave2.image_view_ext.get(&view).map(|e| e.highlighted_animation_images.clone()).unwrap_or_default(),
            )),
            "setAnimationDuration:" => (|| {
                let duration = arg::number_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().animation_duration = duration;
                Ok(DispatchValue::Void)
            })(),
            "animationDuration" => Ok(DispatchValue::Double(
                rt.wave2.image_view_ext.get(&view).map(|e| e.animation_duration).unwrap_or(0.0),
            )),
            "setAnimationRepeatCount:" => (|| {
                let count = arg::int_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().animation_repeat_count = count;
                Ok(DispatchValue::Void)
            })(),
            "animationRepeatCount" => Ok(DispatchValue::Int(
                rt.wave2.image_view_ext.get(&view).map(|e| e.animation_repeat_count).unwrap_or(0) as u64,
            )),
            "startAnimating" => {
                let ext = rt.wave2.image_view_ext.entry(view).or_default();
                ext.animating = true;
                ext.animation_started_ms = rt.wave2.clock_ms;
                Ok(DispatchValue::Void)
            }
            "stopAnimating" => {
                rt.wave2.image_view_ext.entry(view).or_default().animating = false;
                Ok(DispatchValue::Void)
            }
            "isAnimating" => Ok(DispatchValue::Int(
                rt.wave2.image_view_ext.get(&view).map(|e| e.animating).unwrap_or(false) as u64,
            )),
            "setAdjustsImageSizeForAccessibilityContentSizeCategory:" => (|| {
                let adjusts = arg::bool_at(args, 0, selector)?;
                rt.wave2.image_view_ext.entry(view).or_default().adjusts_image_size_for_accessibility = adjusts;
                Ok(DispatchValue::Void)
            })(),
            "adjustsImageSizeForAccessibilityContentSizeCategory" => Ok(DispatchValue::Int(
                rt.wave2.image_view_ext.get(&view).map(|e| e.adjusts_image_size_for_accessibility).unwrap_or(false) as u64,
            )),
            _ => return None,
        });
    }
    // TextKit objects.
    if let Some(result) = dispatch_textkit(rt, selector, object, args) {
        return Some(result);
    }
    None
}

// ---------------------------------------------------------------------------
// Text layout
// ---------------------------------------------------------------------------

/// One laid-out label: wrapped lines with metrics.
#[derive(Debug, Clone)]
pub struct LabelLayout {
    pub lines: Vec<String>,
    pub width: f32,
    pub height: f32,
    pub line_height: f32,
    pub first_baseline: f32,
    pub font: CGFont,
}

/// Word-wrap text to a width with real font advances.
/// Long words split by character.
pub fn wrap_text(text: &str, font: &CGFont, width: f32) -> Vec<String> {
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
                    // Split a long word by character.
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
                lines.push(line);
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
            }
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Character-wrap text to a width.
fn wrap_text_chars(text: &str, font: &CGFont, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut line_width = 0.0f32;
        for ch in paragraph.chars() {
            let cw = font.advance(ch);
            if line_width + cw > width && !line.is_empty() {
                lines.push(line);
                line = String::new();
                line_width = 0.0;
            }
            line.push(ch);
            line_width += cw;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Truncate text to fit a width with an ellipsis: mode 4
/// tail, 5 head, 6 middle.
pub fn truncate_text(text: &str, font: &CGFont, width: f32, mode: i64) -> String {
    if font.measure_text(text) <= width {
        return text.to_string();
    }
    let ellipsis = "…";
    let ellipsis_width = font.measure_text(ellipsis);
    let budget = (width - ellipsis_width).max(0.0);
    match mode {
        5 => {
            // Head: keep the tail.
            let mut kept = String::new();
            let mut w = 0.0f32;
            for ch in text.chars().rev() {
                let cw = font.advance(ch);
                if w + cw > budget {
                    break;
                }
                kept.insert(0, ch);
                w += cw;
            }
            format!("{ellipsis}{kept}")
        }
        6 => {
            // Middle: keep both ends.
            let half = budget / 2.0;
            let mut head = String::new();
            let mut w = 0.0f32;
            for ch in text.chars() {
                let cw = font.advance(ch);
                if w + cw > half {
                    break;
                }
                head.push(ch);
                w += cw;
            }
            let mut tail = String::new();
            let mut w = 0.0f32;
            for ch in text.chars().rev() {
                let cw = font.advance(ch);
                if w + cw > half {
                    break;
                }
                tail.insert(0, ch);
                w += cw;
            }
            format!("{head}{ellipsis}{tail}")
        }
        _ => {
            let mut kept = String::new();
            let mut w = 0.0f32;
            for ch in text.chars() {
                let cw = font.advance(ch);
                if w + cw > budget {
                    break;
                }
                kept.push(ch);
                w += cw;
            }
            format!("{kept}{ellipsis}")
        }
    }
}

/// Lay out a label's text for a width, honoring
/// numberOfLines, lineBreakMode, and font shrinking.
pub fn layout_label_text(
    _rt: &UIKitRuntime,
    label: &UILabel,
    ext: &LabelExt,
    width: f32,
) -> LabelLayout {
    let mut font = label.font.clone();
    let text = label.text.clone();
    let number_of_lines = label.number_of_lines;
    let mode = ext.line_break_mode;
    let mut lines: Vec<String>;
    if number_of_lines == 1 {
        if ext.adjusts_font_size && width.is_finite() {
            let min_scale = if ext.minimum_scale_factor > 0.0 {
                ext.minimum_scale_factor
            } else {
                0.5
            };
            let mut scale = 1.0f32;
            while font.measure_text(&text) > width && scale > min_scale {
                scale = (scale - 0.05).max(min_scale);
                font = label.font.with_size(label.font.size * scale);
            }
        }
        if width.is_finite() && font.measure_text(&text) > width {
            match mode {
                0 | 1 | 2 | 3 => {
                    lines = vec![text.clone()];
                }
                _ => {
                    lines = vec![truncate_text(&text, &font, width, mode)];
                }
            }
        } else {
            lines = vec![text.clone()];
        }
    } else {
        let wrap_width = if width.is_finite() && width > 0.0 {
            width
        } else {
            f32::INFINITY
        };
        lines = match mode {
            1 => wrap_text_chars(&text, &font, wrap_width),
            _ => wrap_text(&text, &font, wrap_width),
        };
        if number_of_lines > 0 && lines.len() > number_of_lines as usize {
            let keep = number_of_lines as usize;
            if mode >= 4 && width.is_finite() {
                // Re-truncate the last kept line including the
                // remaining text.
                let remaining: Vec<String> = lines[keep - 1..].to_vec();
                let joined = remaining.join(" ");
                lines.truncate(keep - 1);
                lines.push(truncate_text(&joined, &font, width, mode));
            } else {
                lines.truncate(keep);
            }
        }
    }
    let line_height = font.line_height();
    let width_out = lines
        .iter()
        .map(|line| font.measure_text(line))
        .fold(0.0f32, f32::max);
    let height = lines.len() as f32 * line_height;
    LabelLayout {
        lines,
        width: width_out,
        height,
        line_height,
        first_baseline: font.ascent(),
        font,
    }
}

/// Draw a label's text into a context inside a rect.
pub fn draw_label_into(
    rt: &UIKitRuntime,
    label: &UILabel,
    ext: &LabelExt,
    ctx: &mut CGContext,
    rect: CGRect,
    alpha: f32,
) {
    let layout = layout_label_text(rt, label, ext, rect.width());
    let color = if ext.highlighted {
        ext.highlighted_text_color.unwrap_or(label.text_color)
    } else if !ext.enabled {
        label.text_color.with_alpha(label.text_color.a * 0.5)
    } else {
        label.text_color
    };
    let color = color.with_alpha(color.a * alpha);
    let block_y = rect.y() + (rect.height() - layout.height) / 2.0;
    for (index, line) in layout.lines.iter().enumerate() {
        let line_width = layout.font.measure_text(line);
        let x = match label.text_alignment {
            1 => rect.x() + (rect.width() - line_width) / 2.0,
            2 => rect.x() + rect.width() - line_width,
            _ => rect.x(),
        };
        let y = block_y + index as f32 * layout.line_height;
        if let Some(shadow) = ext.shadow_color {
            let shadow = shadow.with_alpha(shadow.a * alpha);
            ctx.draw_text(
                line,
                coregraphics::CGPoint::new(x + ext.shadow_offset.0, y + ext.shadow_offset.1),
                &layout.font,
                shadow,
            );
        }
        if label.text_alignment == 3 && index + 1 < layout.lines.len() {
            // Justified: spread words across the width.
            let words: Vec<&str> = line.split(' ').collect();
            if words.len() > 1 {
                let words_width: f32 = words.iter().map(|w| layout.font.measure_text(w)).sum();
                let gap = (rect.width() - words_width) / (words.len() - 1) as f32;
                let mut wx = rect.x();
                for word in &words {
                    ctx.draw_text(word, coregraphics::CGPoint::new(wx, y), &layout.font, color);
                    wx += layout.font.measure_text(word) + gap;
                }
                continue;
            }
        }
        ctx.draw_text(line, coregraphics::CGPoint::new(x, y), &layout.font, color);
    }
}

/// Draw an image state into a rect, honoring rendering mode,
/// tint, and cap insets.
pub fn draw_image_into(
    ctx: &mut CGContext,
    state: &ImageState,
    rect: CGRect,
    tint: Option<CGColor>,
    alpha: f32,
) {
    let template = state.rendering_mode == 2
        || (state.rendering_mode == 0 && state.symbol.is_some());
    let effective_tint = state.tint.or(tint);
    let image = if template || state.tint.is_some() {
        let tint = effective_tint.unwrap_or(CGColor::black());
        tinted_image(&state.image, tint)
    } else {
        state.image.clone()
    };
    let image = if alpha < 1.0 {
        alpha_image(&image, alpha)
    } else {
        image
    };
    if state.cap_insets.0 > 0.0
        || state.cap_insets.1 > 0.0
        || state.cap_insets.2 > 0.0
        || state.cap_insets.3 > 0.0
    {
        draw_resizable(ctx, &image, state, rect);
    } else {
        ctx.draw_image(&image, rect);
    }
}

/// Draw a resizable image with 9-slice cap insets.
fn draw_resizable(ctx: &mut CGContext, image: &coregraphics::CGImage, state: &ImageState, rect: CGRect) {
    let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
    let (top, left, bottom, right) = (
        state.cap_insets.0 * scale,
        state.cap_insets.1 * scale,
        state.cap_insets.2 * scale,
        state.cap_insets.3 * scale,
    );
    let w = image.width as f32;
    let h = image.height as f32;
    let src_x = [0.0, left, w - right, w];
    let src_y = [0.0, top, h - bottom, h];
    let dst_x = [
        rect.x(),
        rect.x() + state.cap_insets.1,
        rect.max_x() - state.cap_insets.3,
        rect.max_x(),
    ];
    let dst_y = [
        rect.y(),
        rect.y() + state.cap_insets.0,
        rect.max_y() - state.cap_insets.2,
        rect.max_y(),
    ];
    for row in 0..3 {
        for col in 0..3 {
            let src = CGRect::new(
                src_x[col],
                src_y[row],
                (src_x[col + 1] - src_x[col]).max(0.0),
                (src_y[row + 1] - src_y[row]).max(0.0),
            );
            let dst = CGRect::new(
                dst_x[col],
                dst_y[row],
                (dst_x[col + 1] - dst_x[col]).max(0.0),
                (dst_y[row + 1] - dst_y[row]).max(0.0),
            );
            if src.width() <= 0.0 || src.height() <= 0.0 || dst.width() <= 0.0 || dst.height() <= 0.0 {
                continue;
            }
            if let Ok(slice) = image.cropped(src) {
                ctx.draw_image(&slice, dst);
            }
        }
    }
}

/// Recolor an image's RGB with a tint, keeping alpha.
fn tinted_image(image: &coregraphics::CGImage, tint: CGColor) -> coregraphics::CGImage {
    let [tr, tg, tb, _] = tint.to_rgba_u8();
    let mut pixels = image.pixels().to_vec();
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[0] = tr;
        chunk[1] = tg;
        chunk[2] = tb;
    }
    coregraphics::CGImage::new(image.width, image.height, pixels).unwrap_or_else(|_| image.clone())
}

/// Multiply an image's alpha.
fn alpha_image(image: &coregraphics::CGImage, alpha: f32) -> coregraphics::CGImage {
    let mut pixels = image.pixels().to_vec();
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[3] = (chunk[3] as f32 * alpha.clamp(0.0, 1.0)) as u8;
    }
    coregraphics::CGImage::new(image.width, image.height, pixels).unwrap_or_else(|_| image.clone())
}

/// The destination rect for an image in a view by content
/// mode.
pub fn content_mode_rect(mode: i64, frame: CGRect, image_size: CGSize) -> CGRect {
    match mode {
        1 | 3 => {
            // aspectFit / redraw
            let scale = (frame.width() / image_size.width.max(1.0))
                .min(frame.height() / image_size.height.max(1.0));
            let w = image_size.width * scale;
            let h = image_size.height * scale;
            CGRect::new(
                frame.x() + (frame.width() - w) / 2.0,
                frame.y() + (frame.height() - h) / 2.0,
                w,
                h,
            )
        }
        2 => {
            // aspectFill
            let scale = (frame.width() / image_size.width.max(1.0))
                .max(frame.height() / image_size.height.max(1.0));
            let w = image_size.width * scale;
            let h = image_size.height * scale;
            CGRect::new(
                frame.x() + (frame.width() - w) / 2.0,
                frame.y() + (frame.height() - h) / 2.0,
                w,
                h,
            )
        }
        4 => CGRect::new(
            frame.x() + (frame.width() - image_size.width) / 2.0,
            frame.y() + (frame.height() - image_size.height) / 2.0,
            image_size.width,
            image_size.height,
        ),
        5 => CGRect::new(
            frame.x() + (frame.width() - image_size.width) / 2.0,
            frame.y(),
            image_size.width,
            image_size.height,
        ),
        6 => CGRect::new(
            frame.x() + (frame.width() - image_size.width) / 2.0,
            frame.max_y() - image_size.height,
            image_size.width,
            image_size.height,
        ),
        7 => CGRect::new(
            frame.x(),
            frame.y() + (frame.height() - image_size.height) / 2.0,
            image_size.width,
            image_size.height,
        ),
        8 => CGRect::new(
            frame.max_x() - image_size.width,
            frame.y() + (frame.height() - image_size.height) / 2.0,
            image_size.width,
            image_size.height,
        ),
        9 => CGRect::new(frame.x(), frame.y(), image_size.width, image_size.height),
        10 => CGRect::new(
            frame.max_x() - image_size.width,
            frame.y(),
            image_size.width,
            image_size.height,
        ),
        11 => CGRect::new(
            frame.x(),
            frame.max_y() - image_size.height,
            image_size.width,
            image_size.height,
        ),
        12 => CGRect::new(
            frame.max_x() - image_size.width,
            frame.max_y() - image_size.height,
            image_size.width,
            image_size.height,
        ),
        _ => frame,
    }
}

/// The image handle an image view currently shows.
pub fn current_image_handle(rt: &UIKitRuntime, view: ViewId) -> u64 {
    let Some(ext) = rt.wave2.image_view_ext.get(&view) else {
        return 0;
    };
    if ext.animating && !ext.animation_images.is_empty() {
        let duration = if ext.animation_duration > 0.0 {
            ext.animation_duration
        } else {
            ext.animation_images.len() as f64 / 30.0
        };
        let elapsed = (rt.wave2.clock_ms.saturating_sub(ext.animation_started_ms)) as f64 / 1000.0;
        let total_frames = ext.animation_images.len();
        let frame = if duration > 0.0 {
            let cycle = elapsed / duration;
            let index = (cycle.fract() * total_frames as f64) as usize;
            index.min(total_frames - 1)
        } else {
            0
        };
        return ext.animation_images[frame];
    }
    if ext.highlighted && ext.highlighted_image != 0 {
        return ext.highlighted_image;
    }
    ext.image
}

// ---------------------------------------------------------------------------
// SF Symbols
// ---------------------------------------------------------------------------

/// A symbol name is filled when any dot-separated component
/// is `fill`, not only a `.fill` suffix: `heart.fill.circle`
/// and `star.circle.fill` are both filled forms. The glyph
/// map is unchanged; the same glyph is drawn filled.
pub fn symbol_is_filled(name: &str) -> bool {
    name.split('.').any(|part| part == "fill")
}

/// The glyph name behind a symbol name: the name with every
/// `fill` component removed, all other components preserved
/// (`star.circle.fill` -> `star.circle`, `heart.fill.circle`
/// -> `heart.circle`).
pub fn symbol_base_name(name: &str) -> String {
    name.split('.')
        .filter(|part| !part.is_empty() && *part != "fill")
        .collect::<Vec<_>>()
        .join(".")
}

/// Trailing components that mark a badge form of a base
/// glyph. A badge name with no glyph of its own resolves to
/// the base glyph (`star.circle` -> `star`).
const SYMBOL_BADGE_COMPONENTS: [&str; 4] = ["circle", "square", "badge", "crop"];

/// Resolve a base name to a glyph the map can draw: the name
/// itself, or the name with trailing badge components
/// stripped one at a time until a glyph exists.
fn resolve_symbol_glyph(base: &str) -> Option<String> {
    let mut candidate = base.to_string();
    loop {
        if symbol_glyph_exists(&candidate) {
            return Some(candidate);
        }
        let (head, tail) = candidate.rsplit_once('.')?;
        if !SYMBOL_BADGE_COMPONENTS.contains(&tail) {
            return None;
        }
        candidate = head.to_string();
    }
}

/// Whether the glyph map draws `name`. Probed on a scratch
/// context so the map stays the single source of truth.
fn symbol_glyph_exists(name: &str) -> bool {
    match CGContext::new(8, 8) {
        Ok(mut scratch) => draw_symbol(&mut scratch, name, 8.0, 8.0, false, 1.0),
        Err(_) => false,
    }
}

/// Glyph-space size per point of font size. Calibrated so
/// the default star's ink measures 14.5x14 pt at the 17 pt
/// body size (the macOS measure: symbol ink is about 1.1x
/// the 13 pt default font size there).
const SYMBOL_EM_SCALE: f32 = 1.035;

/// Render an SF Symbol into a template image. Unknown names
/// return None (nil), matching iOS.
///
/// The image box fits the glyph ink: the glyph is drawn in
/// glyph space, its ink bounds are measured, and the image
/// is the smallest box around the glyph's centering point
/// (the ink bounds center) that holds all ink, so an
/// off-center glyph stays whole and no padding inflates the
/// box. `point_size` is the font size the symbol scales
/// with; the symbol configuration's image scale (0.75 /
/// 1.0 / 1.25) is applied to it by the caller, relative to
/// this em.
pub fn render_symbol(name: &str, point_size: f32, weight: f64) -> Option<coregraphics::CGImage> {
    let filled = symbol_is_filled(name);
    let glyph = resolve_symbol_glyph(&symbol_base_name(name))?;
    let (aspect_w, aspect_h) = symbol_aspect(&glyph);
    let scale = 3.0f32;
    let em = point_size * SYMBOL_EM_SCALE;
    let pw = em * aspect_w;
    let ph = em * aspect_h;
    let w = (pw * scale).ceil().max(1.0) as usize;
    let h = (ph * scale).ceil().max(1.0) as usize;
    let mut ctx = CGContext::new(w, h).ok()?;
    ctx.scale_ctm(scale, scale);
    let stroke = (point_size * 0.09 * (1.0 + weight as f32)).clamp(0.75, point_size * 0.3);
    ctx.set_line_width(stroke);
    ctx.set_fill_color(CGColor::black());
    ctx.set_stroke_color(CGColor::black());
    if !draw_symbol(&mut ctx, &glyph, pw, ph, filled, stroke) {
        return None;
    }
    let image = coregraphics::CGImage::from_context(&ctx);
    Some(ink_fit(image))
}

/// Crop an image to its ink bounds: the smallest box around
/// the ink center holding every inked pixel. An image with
/// no ink is returned unchanged.
fn ink_fit(image: coregraphics::CGImage) -> coregraphics::CGImage {
    let (width, height) = (image.width, image.height);
    let pixels = image.pixels();
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut found = false;
    for y in 0..height {
        for x in 0..width {
            if pixels[(y * width + x) * 4 + 3] > 0 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !found {
        return image;
    }
    image
        .cropped(CGRect::new(
            min_x as f32,
            min_y as f32,
            (max_x - min_x + 1) as f32,
            (max_y - min_y + 1) as f32,
        ))
        .unwrap_or(image)
}

fn symbol_aspect(name: &str) -> (f32, f32) {
    match name {
        "chevron.left" | "chevron.right" | "chevron.compact.left" | "chevron.compact.right" => (0.55, 1.0),
        "chevron.up" | "chevron.down" | "chevron.compact.up" | "chevron.compact.down" => (1.0, 0.55),
        "ellipsis" => (1.6, 1.0),
        "arrow.left" | "arrow.right" => (1.3, 1.0),
        "arrow.up" | "arrow.down" => (1.0, 1.3),
        "minus" | "equal" => (1.2, 1.0),
        _ => (1.0, 1.0),
    }
}


fn pt(x: f32, y: f32) -> coregraphics::CGPoint {
    coregraphics::CGPoint::new(x, y)
}

fn fill_cgpath(ctx: &mut CGContext, path: &coregraphics::CGPath) {
    let _ = coregraphics::fill_path(ctx, path);
}

fn stroke_cgpath(ctx: &mut CGContext, path: &coregraphics::CGPath) {
    for subpath in path.flattened_subpaths() {
        ctx.begin_path();
        for (index, point) in subpath.iter().enumerate() {
            if index == 0 {
                ctx.move_to(*point);
            } else {
                ctx.line_to(*point);
            }
        }
        ctx.stroke_path();
    }
}

fn stroke_ellipse(ctx: &mut CGContext, rect: CGRect) {
    let mut path = coregraphics::CGPath::new();
    path.add_ellipse_in_rect(rect);
    stroke_cgpath(ctx, &path);
}

/// Run `draw` as a knockout: destination-out, so the shapes
/// it paints erase ink already on the canvas. Filled symbol
/// forms knock their inner marks out of the filled body.
fn erase(ctx: &mut CGContext, draw: impl FnOnce(&mut CGContext)) {
    ctx.save_state();
    ctx.set_blend_mode(coregraphics::CGBlendMode::Clear);
    ctx.set_fill_color(CGColor::white());
    ctx.set_stroke_color(CGColor::white());
    draw(ctx);
    ctx.restore_state();
}

/// Draw an inner mark: inked on the outlined form, knocked
/// out of the body on the filled form.
fn mark(ctx: &mut CGContext, filled: bool, draw: impl FnOnce(&mut CGContext)) {
    if filled {
        erase(ctx, draw);
    } else {
        draw(ctx);
    }
}

fn draw_symbol(ctx: &mut CGContext, name: &str, w: f32, h: f32, filled: bool, stroke: f32) -> bool {
    let cx = w / 2.0;
    let cy = h / 2.0;
    let r = w.min(h) / 2.0;
    let inset = stroke;
    match name {
        "star" => {
            let path = star_path(cx, cy, r - inset, (r - inset) * 0.45);
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "heart" => {
            let path = heart_path(cx, cy, r - inset);
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "plus" => {
            ctx.stroke_line(coregraphics::CGPoint::new(cx, cy - r + inset), coregraphics::CGPoint::new(cx, cy + r - inset));
            ctx.stroke_line(coregraphics::CGPoint::new(cx - r + inset, cy), coregraphics::CGPoint::new(cx + r - inset, cy));
            true
        }
        "minus" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, cy), coregraphics::CGPoint::new(w - inset, cy));
            true
        }
        "equal" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, cy - r * 0.25), coregraphics::CGPoint::new(w - inset, cy - r * 0.25));
            ctx.stroke_line(coregraphics::CGPoint::new(inset, cy + r * 0.25), coregraphics::CGPoint::new(w - inset, cy + r * 0.25));
            true
        }
        "xmark" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, inset), coregraphics::CGPoint::new(w - inset, h - inset));
            ctx.stroke_line(coregraphics::CGPoint::new(w - inset, inset), coregraphics::CGPoint::new(inset, h - inset));
            true
        }
        "checkmark" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.15, h * 0.55));
            path.add_line_to(pt(w * 0.4, h * 0.8));
            path.add_line_to(pt(w * 0.85, h * 0.2));
            stroke_cgpath(ctx, &path);
            true
        }
        "chevron.left" | "chevron.compact.left" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.7, h * 0.15));
            path.add_line_to(pt(w * 0.3, cy));
            path.add_line_to(pt(w * 0.7, h * 0.85));
            stroke_cgpath(ctx, &path);
            true
        }
        "chevron.right" | "chevron.compact.right" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.3, h * 0.15));
            path.add_line_to(pt(w * 0.7, cy));
            path.add_line_to(pt(w * 0.3, h * 0.85));
            stroke_cgpath(ctx, &path);
            true
        }
        "chevron.up" | "chevron.compact.up" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.15, h * 0.7));
            path.add_line_to(pt(cx, h * 0.3));
            path.add_line_to(pt(w * 0.85, h * 0.7));
            stroke_cgpath(ctx, &path);
            true
        }
        "chevron.down" | "chevron.compact.down" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.15, h * 0.3));
            path.add_line_to(pt(cx, h * 0.7));
            path.add_line_to(pt(w * 0.85, h * 0.3));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.left" => {
            ctx.stroke_line(coregraphics::CGPoint::new(w - inset, cy), coregraphics::CGPoint::new(inset, cy));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.4, h * 0.2));
            path.add_line_to(pt(inset, cy));
            path.add_line_to(pt(w * 0.4, h * 0.8));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.right" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, cy), coregraphics::CGPoint::new(w - inset, cy));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.6, h * 0.2));
            path.add_line_to(pt(w - inset, cy));
            path.add_line_to(pt(w * 0.6, h * 0.8));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.up" => {
            ctx.stroke_line(coregraphics::CGPoint::new(cx, h - inset), coregraphics::CGPoint::new(cx, inset));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.2, h * 0.4));
            path.add_line_to(pt(cx, inset));
            path.add_line_to(pt(w * 0.8, h * 0.4));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.down" => {
            ctx.stroke_line(coregraphics::CGPoint::new(cx, inset), coregraphics::CGPoint::new(cx, h - inset));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.2, h * 0.6));
            path.add_line_to(pt(cx, h - inset));
            path.add_line_to(pt(w * 0.8, h * 0.6));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.up.right" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, h - inset), coregraphics::CGPoint::new(w - inset, inset));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.4, inset));
            path.add_line_to(pt(w - inset, inset));
            path.add_line_to(pt(w - inset, h * 0.6));
            stroke_cgpath(ctx, &path);
            true
        }
        "arrow.counterclockwise" | "arrow.triangle.2.circlepath" => {
            stroke_ellipse(ctx, CGRect::new(inset + stroke, inset + stroke, w - 2.0 * (inset + stroke), h - 2.0 * (inset + stroke)));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx, inset));
            path.add_line_to(pt(cx + r * 0.35, inset + r * 0.3));
            path.add_line_to(pt(cx - r * 0.2, inset + r * 0.35));
            fill_cgpath(ctx, &path);
            true
        }
        "magnifyingglass" => {
            let lens = CGRect::new(inset, inset, w * 0.62, h * 0.62);
            if filled {
                ctx.fill_ellipse(lens);
            } else {
                stroke_ellipse(ctx, lens);
            }
            ctx.stroke_line(coregraphics::CGPoint::new(w * 0.62, h * 0.62), coregraphics::CGPoint::new(w - inset, h - inset));
            true
        }
        "gearshape" | "gear" => {
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                let x = cx + angle.cos() * r * 0.8;
                let y = cy + angle.sin() * r * 0.8;
                ctx.fill_rect(CGRect::new(x - stroke, y - stroke, stroke * 2.0, stroke * 2.0));
            }
            if filled {
                ctx.fill_ellipse(CGRect::new(cx - r * 0.75, cy - r * 0.75, r * 1.5, r * 1.5));
            } else {
                stroke_ellipse(ctx, CGRect::new(cx - r * 0.75, cy - r * 0.75, r * 1.5, r * 1.5));
            }
            erase(ctx, |ctx| {
                ctx.fill_ellipse(CGRect::new(cx - r * 0.3, cy - r * 0.3, r * 0.6, r * 0.6));
            });
            true
        }
        "person" | "person.crop.circle" => {
            let head = CGRect::new(cx - r * 0.32, cy - r * 0.75, r * 0.64, r * 0.64);
            let shoulders = CGRect::new(cx - r * 0.7, cy + r * 0.15, r * 1.4, r * 0.9);
            if name == "person.crop.circle" && filled {
                ctx.fill_ellipse(CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset));
                erase(ctx, |ctx| {
                    ctx.fill_ellipse(head);
                    ctx.fill_ellipse(shoulders);
                });
            } else {
                if name == "person.crop.circle" {
                    stroke_ellipse(ctx, CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset));
                }
                if filled {
                    ctx.fill_ellipse(head);
                    ctx.fill_ellipse(shoulders);
                } else {
                    stroke_ellipse(ctx, head);
                    stroke_ellipse(ctx, shoulders);
                }
            }
            true
        }
        "house" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.5));
            path.add_line_to(pt(cx, inset));
            path.add_line_to(pt(w - inset, h * 0.5));
            path.add_line_to(pt(w - inset, h - inset));
            path.add_line_to(pt(inset, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "trash" => {
            ctx.stroke_line(coregraphics::CGPoint::new(inset, h * 0.25), coregraphics::CGPoint::new(w - inset, h * 0.25));
            ctx.stroke_line(coregraphics::CGPoint::new(cx - r * 0.2, h * 0.25), coregraphics::CGPoint::new(cx - r * 0.2, inset));
            ctx.stroke_line(coregraphics::CGPoint::new(cx + r * 0.2, h * 0.25), coregraphics::CGPoint::new(cx + r * 0.2, inset));
            if filled {
                ctx.fill_rect(CGRect::new(w * 0.2, h * 0.25, w * 0.6, h * 0.65));
            } else {
                ctx.stroke_rect(CGRect::new(w * 0.2, h * 0.25, w * 0.6, h * 0.65));
            }
            true
        }
        "pencil" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.2, h * 0.8));
            path.add_line_to(pt(w * 0.75, h * 0.25));
            path.add_line_to(pt(w * 0.85, h * 0.35));
            path.add_line_to(pt(w * 0.3, h * 0.9));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "camera" => {
            let body = CGRect::new(inset, h * 0.3, w - 2.0 * inset, h * 0.55);
            let lens = CGRect::new(cx - r * 0.28, cy - r * 0.28 + h * 0.05, r * 0.56, r * 0.56);
            if filled {
                ctx.fill_rect(body);
                erase(ctx, |ctx| ctx.fill_ellipse(lens));
            } else {
                ctx.stroke_rect(body);
                stroke_ellipse(ctx, lens);
            }
            ctx.fill_rect(CGRect::new(cx - r * 0.2, h * 0.18, r * 0.4, h * 0.12));
            true
        }
        "photo" => {
            let frame = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
            let sun = CGRect::new(w * 0.22, h * 0.2, r * 0.3, r * 0.3);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h - inset));
            path.add_line_to(pt(w * 0.4, h * 0.55));
            path.add_line_to(pt(w * 0.6, h * 0.7));
            path.add_line_to(pt(w * 0.75, h * 0.55));
            path.add_line_to(pt(w - inset, h - inset));
            if filled {
                ctx.fill_rect(frame);
                erase(ctx, |ctx| {
                    ctx.fill_ellipse(sun);
                    stroke_cgpath(ctx, &path);
                });
            } else {
                ctx.stroke_rect(frame);
                ctx.fill_ellipse(sun);
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "bell" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.6, h * 0.75));
            path.add_line_to(pt(cx - r * 0.6, cy));
            path.add_curve_to(pt(cx - r * 0.6, inset), pt(cx + r * 0.6, inset), pt(cx + r * 0.6, cy));
            path.add_line_to(pt(cx + r * 0.6, h * 0.75));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            ctx.fill_ellipse(CGRect::new(cx - stroke, h * 0.8, stroke * 2.0, stroke * 2.0));
            true
        }
        "envelope" => {
            let body = CGRect::new(inset, h * 0.25, w - 2.0 * inset, h * 0.5);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.25));
            path.add_line_to(pt(cx, cy + r * 0.1));
            path.add_line_to(pt(w - inset, h * 0.25));
            if filled {
                ctx.fill_rect(body);
                erase(ctx, |ctx| stroke_cgpath(ctx, &path));
            } else {
                ctx.stroke_rect(body);
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "phone" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.25, inset));
            path.add_line_to(pt(w * 0.45, inset));
            path.add_line_to(pt(w * 0.5, h * 0.35));
            path.add_line_to(pt(w * 0.4, h * 0.45));
            path.add_curve_to(pt(w * 0.5, h * 0.6), pt(w * 0.6, h * 0.65), pt(w * 0.7, h * 0.6));
            path.add_line_to(pt(w * 0.8, h * 0.55));
            path.add_line_to(pt(w * 0.85, h * 0.8));
            path.add_line_to(pt(w * 0.7, h * 0.9));
            path.add_curve_to(pt(w * 0.4, h * 0.85), pt(w * 0.2, h * 0.6), pt(w * 0.2, h * 0.3));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "clock" => {
            let face = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
            if filled {
                ctx.fill_ellipse(face);
            } else {
                stroke_ellipse(ctx, face);
            }
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx, cy), coregraphics::CGPoint::new(cx, cy - r * 0.55));
                ctx.stroke_line(coregraphics::CGPoint::new(cx, cy), coregraphics::CGPoint::new(cx + r * 0.4, cy));
            });
            true
        }
        "calendar" => {
            let body = CGRect::new(inset, h * 0.2, w - 2.0 * inset, h * 0.7);
            if filled {
                ctx.fill_rect(body);
            } else {
                ctx.stroke_rect(body);
            }
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(inset, h * 0.38), coregraphics::CGPoint::new(w - inset, h * 0.38));
            });
            ctx.stroke_line(coregraphics::CGPoint::new(w * 0.3, inset), coregraphics::CGPoint::new(w * 0.3, h * 0.3));
            ctx.stroke_line(coregraphics::CGPoint::new(w * 0.7, inset), coregraphics::CGPoint::new(w * 0.7, h * 0.3));
            true
        }
        "folder" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.85));
            path.add_line_to(pt(inset, h * 0.25));
            path.add_line_to(pt(w * 0.45, h * 0.25));
            path.add_line_to(pt(w * 0.55, h * 0.4));
            path.add_line_to(pt(w - inset, h * 0.4));
            path.add_line_to(pt(w - inset, h * 0.85));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "doc" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.25, inset));
            path.add_line_to(pt(w * 0.6, inset));
            path.add_line_to(pt(w * 0.8, h * 0.3));
            path.add_line_to(pt(w * 0.8, h - inset));
            path.add_line_to(pt(w * 0.25, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "square.and.arrow.up" => {
            ctx.stroke_line(coregraphics::CGPoint::new(cx, h * 0.55), coregraphics::CGPoint::new(cx, inset));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.3, h * 0.28));
            path.add_line_to(pt(cx, inset));
            path.add_line_to(pt(cx + r * 0.3, h * 0.28));
            stroke_cgpath(ctx, &path);
            let mut box_path = coregraphics::CGPath::new();
            box_path.move_to(pt(w * 0.2, h * 0.35));
            box_path.add_line_to(pt(w * 0.2, h - inset));
            box_path.add_line_to(pt(w * 0.8, h - inset));
            box_path.add_line_to(pt(w * 0.8, h * 0.35));
            stroke_cgpath(ctx, &box_path);
            true
        }
        "ellipsis" => {
            for i in 0..3 {
                let x = w * (0.2 + 0.3 * i as f32);
                ctx.fill_ellipse(CGRect::new(x - stroke * 1.2, cy - stroke * 1.2, stroke * 2.4, stroke * 2.4));
            }
            true
        }
        "exclamationmark.triangle" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx, inset));
            path.add_line_to(pt(w - inset, h - inset));
            path.add_line_to(pt(inset, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx, h * 0.4), coregraphics::CGPoint::new(cx, h * 0.68));
                ctx.fill_ellipse(CGRect::new(cx - stroke * 0.8, h * 0.74, stroke * 1.6, stroke * 1.6));
            });
            true
        }
        "info.circle" => {
            let disc = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
            if filled {
                ctx.fill_ellipse(disc);
            } else {
                stroke_ellipse(ctx, disc);
            }
            mark(ctx, filled, |ctx| {
                ctx.fill_ellipse(CGRect::new(cx - stroke * 0.8, h * 0.28, stroke * 1.6, stroke * 1.6));
                ctx.stroke_line(coregraphics::CGPoint::new(cx, h * 0.45), coregraphics::CGPoint::new(cx, h * 0.72));
            });
            true
        }
        "questionmark.circle" => {
            let disc = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
            if filled {
                ctx.fill_ellipse(disc);
            } else {
                stroke_ellipse(ctx, disc);
            }
            let font = CGFont::test_font(h * 0.55);
            let origin = coregraphics::CGPoint::new(cx - font.measure_text("?") / 2.0, h * 0.22);
            let ink = if filled { CGColor::white() } else { CGColor::black() };
            mark(ctx, filled, |ctx| {
                ctx.draw_text("?", origin, &font, ink);
            });
            true
        }
        "play" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.3, inset));
            path.add_line_to(pt(w - inset, cy));
            path.add_line_to(pt(w * 0.3, h - inset));
            path.close();
            fill_cgpath(ctx, &path);
            true
        }
        "pause" => {
            ctx.fill_rect(CGRect::new(w * 0.25, inset, stroke * 2.0, h - 2.0 * inset));
            ctx.fill_rect(CGRect::new(w * 0.65, inset, stroke * 2.0, h - 2.0 * inset));
            true
        }
        "stop" => {
            ctx.fill_rect(CGRect::new(w * 0.2, h * 0.2, w * 0.6, h * 0.6));
            true
        }
        "forward" => {
            for x in [w * 0.12, w * 0.5] {
                let mut path = coregraphics::CGPath::new();
                path.move_to(pt(x, inset));
                path.add_line_to(pt(x + w * 0.35, cy));
                path.add_line_to(pt(x, h - inset));
                path.close();
                fill_cgpath(ctx, &path);
            }
            true
        }
        "backward" => {
            for x in [w * 0.88, w * 0.5] {
                let mut path = coregraphics::CGPath::new();
                path.move_to(pt(x, inset));
                path.add_line_to(pt(x - w * 0.35, cy));
                path.add_line_to(pt(x, h - inset));
                path.close();
                fill_cgpath(ctx, &path);
            }
            true
        }
        "lock" => {
            let body = CGRect::new(w * 0.2, h * 0.42, w * 0.6, h * 0.5);
            if filled {
                ctx.fill_rect(body);
            } else {
                ctx.stroke_rect(body);
            }
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.35, h * 0.42));
            path.add_curve_to(pt(w * 0.35, h * 0.1), pt(w * 0.65, h * 0.1), pt(w * 0.65, h * 0.42));
            stroke_cgpath(ctx, &path);
            mark(ctx, filled, |ctx| {
                ctx.fill_ellipse(CGRect::new(cx - stroke, cy, stroke * 2.0, stroke * 2.0));
            });
            true
        }
        "eye" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, cy));
            path.add_curve_to(pt(w * 0.3, h * 0.15), pt(w * 0.7, h * 0.15), pt(w - inset, cy));
            path.add_curve_to(pt(w * 0.7, h * 0.85), pt(w * 0.3, h * 0.85), pt(inset, cy));
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            mark(ctx, filled, |ctx| {
                ctx.fill_ellipse(CGRect::new(cx - r * 0.22, cy - r * 0.22, r * 0.44, r * 0.44));
            });
            true
        }
        "bookmark" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.25, inset));
            path.add_line_to(pt(w * 0.75, inset));
            path.add_line_to(pt(w * 0.75, h - inset));
            path.add_line_to(pt(cx, h * 0.7));
            path.add_line_to(pt(w * 0.25, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "tag" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.5));
            path.add_line_to(pt(inset, inset));
            path.add_line_to(pt(w * 0.5, inset));
            path.add_line_to(pt(w - inset, h * 0.5));
            path.add_line_to(pt(w * 0.5, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "cart" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.15));
            path.add_line_to(pt(w * 0.2, h * 0.15));
            path.add_line_to(pt(w * 0.3, h * 0.65));
            path.add_line_to(pt(w * 0.85, h * 0.65));
            path.add_line_to(pt(w * 0.9, h * 0.3));
            path.add_line_to(pt(w * 0.25, h * 0.3));
            if filled {
                path.close();
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            ctx.fill_ellipse(CGRect::new(w * 0.3, h * 0.8, stroke * 2.0, stroke * 2.0));
            ctx.fill_ellipse(CGRect::new(w * 0.75, h * 0.8, stroke * 2.0, stroke * 2.0));
            true
        }
        "creditcard" => {
            let body = CGRect::new(inset, h * 0.25, w - 2.0 * inset, h * 0.5);
            if filled {
                ctx.fill_rect(body);
            } else {
                ctx.stroke_rect(body);
            }
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(inset, h * 0.42), coregraphics::CGPoint::new(w - inset, h * 0.42));
            });
            true
        }
        "location" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx, h - inset));
            path.add_curve_to(pt(cx - r * 0.7, cy), pt(cx - r * 0.6, inset), pt(cx, inset));
            path.add_curve_to(pt(cx + r * 0.6, inset), pt(cx + r * 0.7, cy), pt(cx, h - inset));
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            erase(ctx, |ctx| {
                ctx.fill_ellipse(CGRect::new(cx - r * 0.2, cy - r * 0.35, r * 0.4, r * 0.4));
            });
            true
        }
        "map" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.25));
            path.add_line_to(pt(w * 0.35, h * 0.15));
            path.add_line_to(pt(w * 0.65, h * 0.3));
            path.add_line_to(pt(w - inset, h * 0.2));
            path.add_line_to(pt(w - inset, h * 0.8));
            path.add_line_to(pt(w * 0.65, h * 0.9));
            path.add_line_to(pt(w * 0.35, h * 0.75));
            path.add_line_to(pt(inset, h * 0.85));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(w * 0.35, h * 0.15), coregraphics::CGPoint::new(w * 0.35, h * 0.75));
                ctx.stroke_line(coregraphics::CGPoint::new(w * 0.65, h * 0.3), coregraphics::CGPoint::new(w * 0.65, h * 0.9));
            });
            true
        }
        "sun.max" => {
            ctx.fill_ellipse(CGRect::new(cx - r * 0.35, cy - r * 0.35, r * 0.7, r * 0.7));
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::FRAC_PI_4;
                let x1 = cx + angle.cos() * r * 0.55;
                let y1 = cy + angle.sin() * r * 0.55;
                let x2 = cx + angle.cos() * r * 0.9;
                let y2 = cy + angle.sin() * r * 0.9;
                ctx.stroke_line(coregraphics::CGPoint::new(x1, y1), coregraphics::CGPoint::new(x2, y2));
            }
            true
        }
        "moon" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.75, inset));
            path.add_curve_to(pt(w * 0.35, h * 0.25), pt(w * 0.35, h * 0.75), pt(w * 0.75, h - inset));
            path.add_curve_to(pt(w * 0.5, h * 0.75), pt(w * 0.5, h * 0.25), pt(w * 0.75, inset));
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "cloud" => {
            let puffs = [
                CGRect::new(w * 0.25, h * 0.3, w * 0.5, h * 0.45),
                CGRect::new(inset, h * 0.45, w * 0.45, h * 0.35),
                CGRect::new(w * 0.5, h * 0.45, w * 0.45, h * 0.35),
            ];
            for puff in puffs {
                if filled {
                    ctx.fill_ellipse(puff);
                } else {
                    stroke_ellipse(ctx, puff);
                }
            }
            true
        }
        "bolt" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.55, inset));
            path.add_line_to(pt(w * 0.25, h * 0.55));
            path.add_line_to(pt(w * 0.45, h * 0.55));
            path.add_line_to(pt(w * 0.4, h - inset));
            path.add_line_to(pt(w * 0.75, h * 0.45));
            path.add_line_to(pt(w * 0.55, h * 0.45));
            path.close();
            fill_cgpath(ctx, &path);
            true
        }
        "flame" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx, inset));
            path.add_curve_to(pt(w * 0.75, h * 0.35), pt(w * 0.85, h * 0.6), pt(w * 0.7, h * 0.8));
            path.add_curve_to(pt(w * 0.55, h * 0.95), pt(w * 0.45, h * 0.95), pt(w * 0.3, h * 0.8));
            path.add_curve_to(pt(w * 0.15, h * 0.6), pt(w * 0.3, h * 0.4), pt(cx, inset));
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "globe" => {
            let disc = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
            if filled {
                ctx.fill_ellipse(disc);
            } else {
                stroke_ellipse(ctx, disc);
            }
            mark(ctx, filled, |ctx| {
                stroke_ellipse(ctx, CGRect::new(cx - r * 0.45, inset, r * 0.9, h - 2.0 * inset));
                ctx.stroke_line(coregraphics::CGPoint::new(inset, cy), coregraphics::CGPoint::new(w - inset, cy));
            });
            true
        }
        "mic" => {
            let capsule = CGRect::new(cx - r * 0.25, inset, r * 0.5, h * 0.55);
            if filled {
                ctx.fill_rect(capsule);
            } else {
                ctx.stroke_rect(capsule);
            }
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.5, h * 0.45));
            path.add_curve_to(pt(cx - r * 0.5, h * 0.85), pt(cx + r * 0.5, h * 0.85), pt(cx + r * 0.5, h * 0.45));
            stroke_cgpath(ctx, &path);
            ctx.stroke_line(coregraphics::CGPoint::new(cx, h * 0.8), coregraphics::CGPoint::new(cx, h - inset));
            true
        }
        "video" => {
            let body = CGRect::new(inset, h * 0.25, w * 0.6, h * 0.5);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.68, h * 0.42));
            path.add_line_to(pt(w - inset, h * 0.28));
            path.add_line_to(pt(w - inset, h * 0.72));
            path.add_line_to(pt(w * 0.68, h * 0.58));
            path.close();
            if filled {
                ctx.fill_rect(body);
                fill_cgpath(ctx, &path);
            } else {
                ctx.stroke_rect(body);
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "message" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.2));
            path.add_line_to(pt(w - inset, h * 0.2));
            path.add_line_to(pt(w - inset, h * 0.7));
            path.add_line_to(pt(w * 0.4, h * 0.7));
            path.add_line_to(pt(w * 0.25, h * 0.9));
            path.add_line_to(pt(w * 0.25, h * 0.7));
            path.add_line_to(pt(inset, h * 0.7));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "wifi" => {
            for i in 0..3 {
                let rr = r * (0.35 + 0.28 * i as f32);
                stroke_ellipse(ctx, CGRect::new(cx - rr, h * 0.85 - rr, rr * 2.0, rr * 2.0));
            }
            ctx.fill_ellipse(CGRect::new(cx - stroke, h * 0.82, stroke * 2.0, stroke * 2.0));
            true
        }
        "speaker.wave.2" | "speaker" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, h * 0.4));
            path.add_line_to(pt(w * 0.25, h * 0.4));
            path.add_line_to(pt(w * 0.5, h * 0.2));
            path.add_line_to(pt(w * 0.5, h * 0.8));
            path.add_line_to(pt(w * 0.25, h * 0.6));
            path.add_line_to(pt(inset, h * 0.6));
            path.close();
            fill_cgpath(ctx, &path);
            stroke_ellipse(ctx, CGRect::new(w * 0.45, h * 0.3, w * 0.3, h * 0.4));
            stroke_ellipse(ctx, CGRect::new(w * 0.55, h * 0.2, w * 0.4, h * 0.6));
            true
        }
        "hand.thumbsup" => {
            let cuff = CGRect::new(w * 0.15, h * 0.45, w * 0.2, h * 0.45);
            if filled {
                ctx.fill_rect(cuff);
            } else {
                ctx.stroke_rect(cuff);
            }
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.35, h * 0.9));
            path.add_line_to(pt(w * 0.35, h * 0.5));
            path.add_line_to(pt(w * 0.55, h * 0.2));
            path.add_line_to(pt(w * 0.7, h * 0.2));
            path.add_line_to(pt(w * 0.65, h * 0.45));
            path.add_line_to(pt(w * 0.85, h * 0.45));
            path.add_line_to(pt(w * 0.8, h * 0.9));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "plus.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx, cy - r * 0.4), coregraphics::CGPoint::new(cx, cy + r * 0.4));
                ctx.stroke_line(coregraphics::CGPoint::new(cx - r * 0.4, cy), coregraphics::CGPoint::new(cx + r * 0.4, cy));
            });
            true
        }
        "minus.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx - r * 0.4, cy), coregraphics::CGPoint::new(cx + r * 0.4, cy));
            });
            true
        }
        "xmark.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx - r * 0.3, cy - r * 0.3), coregraphics::CGPoint::new(cx + r * 0.3, cy + r * 0.3));
                ctx.stroke_line(coregraphics::CGPoint::new(cx + r * 0.3, cy - r * 0.3), coregraphics::CGPoint::new(cx - r * 0.3, cy + r * 0.3));
            });
            true
        }
        "checkmark.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.35, cy));
            path.add_line_to(pt(cx - r * 0.1, cy + r * 0.3));
            path.add_line_to(pt(cx + r * 0.4, cy - r * 0.3));
            mark(ctx, filled, |ctx| stroke_cgpath(ctx, &path));
            true
        }
        "heart.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let path = heart_path(cx, cy, r * 0.5);
            mark(ctx, filled, |ctx| fill_cgpath(ctx, &path));
            true
        }
        "slider.horizontal.3" => {
            for (i, frac) in [0.3, 0.65, 0.45].iter().enumerate() {
                let y = h * (0.25 + 0.25 * i as f32);
                ctx.stroke_line(coregraphics::CGPoint::new(inset, y), coregraphics::CGPoint::new(w - inset, y));
                ctx.fill_ellipse(CGRect::new(w * frac - stroke * 1.4, y - stroke * 1.4, stroke * 2.8, stroke * 2.8));
            }
            true
        }
        "line.3.horizontal" => {
            for i in 0..3 {
                let y = h * (0.25 + 0.25 * i as f32);
                ctx.stroke_line(coregraphics::CGPoint::new(inset, y), coregraphics::CGPoint::new(w - inset, y));
            }
            true
        }
        "square" => {
            if filled {
                ctx.fill_rect(CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset));
            } else {
                ctx.stroke_rect(CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset));
            }
            true
        }
        "circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            true
        }
        "rectangle" => {
            let body = CGRect::new(inset, h * 0.25, w - 2.0 * inset, h * 0.5);
            if filled {
                ctx.fill_rect(body);
            } else {
                ctx.stroke_rect(body);
            }
            true
        }
        "triangle" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx, inset));
            path.add_line_to(pt(w - inset, h - inset));
            path.add_line_to(pt(inset, h - inset));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "link" => {
            stroke_ellipse(ctx, CGRect::new(inset, h * 0.35, w * 0.45, h * 0.3));
            stroke_ellipse(ctx, CGRect::new(w * 0.5, h * 0.35, w * 0.45, h * 0.3));
            true
        }
        "paperplane" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(inset, cy));
            path.add_line_to(pt(w - inset, inset));
            path.add_line_to(pt(w * 0.6, h - inset));
            path.add_line_to(pt(w * 0.45, h * 0.6));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "share" | "arrow.up.doc" => {
            ctx.stroke_line(coregraphics::CGPoint::new(cx, h * 0.6), coregraphics::CGPoint::new(cx, inset));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.3, h * 0.28));
            path.add_line_to(pt(cx, inset));
            path.add_line_to(pt(cx + r * 0.3, h * 0.28));
            stroke_cgpath(ctx, &path);
            ctx.stroke_rect(CGRect::new(w * 0.2, h * 0.4, w * 0.6, h * 0.5));
            true
        }
        "download" | "arrow.down.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.25, cy + r * 0.1));
            path.add_line_to(pt(cx, cy + r * 0.4));
            path.add_line_to(pt(cx + r * 0.25, cy + r * 0.1));
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx, cy - r * 0.4), coregraphics::CGPoint::new(cx, cy + r * 0.35));
                stroke_cgpath(ctx, &path);
            });
            true
        }
        "arrow.up.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.25, cy - r * 0.1));
            path.add_line_to(pt(cx, cy - r * 0.4));
            path.add_line_to(pt(cx + r * 0.25, cy - r * 0.1));
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx, cy + r * 0.4), coregraphics::CGPoint::new(cx, cy - r * 0.35));
                stroke_cgpath(ctx, &path);
            });
            true
        }
        "arrow.left.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx - r * 0.1, cy - r * 0.25));
            path.add_line_to(pt(cx - r * 0.4, cy));
            path.add_line_to(pt(cx - r * 0.1, cy + r * 0.25));
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx + r * 0.4, cy), coregraphics::CGPoint::new(cx - r * 0.35, cy));
                stroke_cgpath(ctx, &path);
            });
            true
        }
        "arrow.right.circle" => {
            circle_symbol(ctx, w, h, filled, inset);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(cx + r * 0.1, cy - r * 0.25));
            path.add_line_to(pt(cx + r * 0.4, cy));
            path.add_line_to(pt(cx + r * 0.1, cy + r * 0.25));
            mark(ctx, filled, |ctx| {
                ctx.stroke_line(coregraphics::CGPoint::new(cx - r * 0.4, cy), coregraphics::CGPoint::new(cx + r * 0.35, cy));
                stroke_cgpath(ctx, &path);
            });
            true
        }
        "list.bullet" => {
            for i in 0..3 {
                let y = h * (0.25 + 0.25 * i as f32);
                ctx.fill_ellipse(CGRect::new(w * 0.15, y - stroke, stroke * 2.0, stroke * 2.0));
                ctx.stroke_line(coregraphics::CGPoint::new(w * 0.35, y), coregraphics::CGPoint::new(w - inset, y));
            }
            true
        }
        "calendar.badge.plus" | "calendar.badge.clock" => {
            ctx.stroke_rect(CGRect::new(inset, h * 0.2, w * 0.75, h * 0.65));
            ctx.stroke_line(coregraphics::CGPoint::new(inset, h * 0.38), coregraphics::CGPoint::new(w * 0.75 + inset, h * 0.38));
            ctx.fill_ellipse(CGRect::new(w * 0.6, h * 0.6, w * 0.35, h * 0.35));
            true
        }
        "music.note" => {
            ctx.fill_ellipse(CGRect::new(w * 0.25, h * 0.65, r * 0.45, r * 0.35));
            ctx.fill_rect(CGRect::new(w * 0.62, h * 0.15, stroke * 1.5, h * 0.55));
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.62, h * 0.15));
            path.add_line_to(pt(w * 0.85, h * 0.25));
            path.add_line_to(pt(w * 0.85, h * 0.4));
            path.add_line_to(pt(w * 0.62, h * 0.3));
            path.close();
            fill_cgpath(ctx, &path);
            true
        }
        "text.bubble" | "bubble.left" => {
            let body = CGRect::new(inset, h * 0.15, w - 2.0 * inset, h * 0.6);
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.3, h * 0.75));
            path.add_line_to(pt(w * 0.25, h * 0.95));
            path.add_line_to(pt(w * 0.5, h * 0.75));
            if filled {
                ctx.fill_rect(body);
                path.close();
                fill_cgpath(ctx, &path);
            } else {
                ctx.stroke_rect(body);
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "arrowshape.turn.up.left" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.3, h * 0.25));
            path.add_line_to(pt(inset, h * 0.5));
            path.add_line_to(pt(w * 0.3, h * 0.75));
            path.add_line_to(pt(w * 0.3, h * 0.6));
            path.add_line_to(pt(w * 0.85, h * 0.6));
            path.add_line_to(pt(w * 0.85, h * 0.9));
            path.add_line_to(pt(w * 0.3, h * 0.9));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        "arrowshape.turn.up.right" => {
            let mut path = coregraphics::CGPath::new();
            path.move_to(pt(w * 0.7, h * 0.25));
            path.add_line_to(pt(w - inset, h * 0.5));
            path.add_line_to(pt(w * 0.7, h * 0.75));
            path.add_line_to(pt(w * 0.7, h * 0.6));
            path.add_line_to(pt(w * 0.15, h * 0.6));
            path.add_line_to(pt(w * 0.15, h * 0.9));
            path.add_line_to(pt(w * 0.7, h * 0.9));
            path.close();
            if filled {
                fill_cgpath(ctx, &path);
            } else {
                stroke_cgpath(ctx, &path);
            }
            true
        }
        _ => false,
    }
}

fn circle_symbol(ctx: &mut CGContext, w: f32, h: f32, filled: bool, inset: f32) {
    let rect = CGRect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
    if filled {
        ctx.fill_ellipse(rect);
    } else {
        stroke_ellipse(ctx, rect);
    }
}

fn star_path(cx: f32, cy: f32, outer: f32, inner: f32) -> coregraphics::CGPath {
    let mut path = coregraphics::CGPath::new();
    for i in 0..10 {
        let radius = if i % 2 == 0 { outer } else { inner };
        let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        let x = cx + angle.cos() * radius;
        let y = cy + angle.sin() * radius;
        if i == 0 {
            path.move_to(pt(x, y));
        } else {
            path.add_line_to(pt(x, y));
        }
    }
    path.close();
    path
}

fn heart_path(cx: f32, cy: f32, r: f32) -> coregraphics::CGPath {
    // Full lobes and a deep tip, at SF heart proportions
    // (ink about as wide as it is tall).
    let mut path = coregraphics::CGPath::new();
    path.move_to(pt(cx, cy + r * 1.0));
    path.add_curve_to(pt(cx - r * 1.6, cy + r * 0.15), pt(cx - r * 0.85, cy - r * 1.0), pt(cx, cy - r * 0.35));
    path.add_curve_to(pt(cx + r * 0.85, cy - r * 1.0), pt(cx + r * 1.6, cy + r * 0.15), pt(cx, cy + r * 1.0));
    path.close();
    path
}

// ---------------------------------------------------------------------------
// TextKit
// ---------------------------------------------------------------------------

/// Lay out text into lines for a container width, returning
/// (line text, line rect) pairs in container coordinates.
fn textkit_lines(
    runs: &[AttrRun],
    container: &TextContainerState,
) -> Vec<(String, CGRect, CGFont)> {
    let text: String = runs.iter().map(|r| r.text.clone()).collect();
    let font = runs
        .first()
        .and_then(|r| r.font.clone())
        .unwrap_or_else(|| CGFont::test_font(17.0));
    let width = (container.size.width - container.line_fragment_padding * 2.0).max(1.0);
    let mut lines = wrap_text(&text, &font, width);
    if container.maximum_lines > 0 && lines.len() > container.maximum_lines as usize {
        lines.truncate(container.maximum_lines as usize);
    }
    let line_height = font.line_height();
    lines
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            let w = font.measure_text(&line);
            (
                line,
                CGRect::new(
                    container.line_fragment_padding,
                    index as f32 * line_height,
                    w,
                    line_height,
                ),
                font.clone(),
            )
        })
        .collect()
}

fn dispatch_textkit(
    rt: &mut UIKitRuntime,
    selector: &str,
    object: u64,
    args: &[DispatchArg],
) -> Option<Result<DispatchValue, UIKitError>> {
    // NSTextStorage
    if rt.wave2.textkit.storages.contains_key(&object) {
        return Some(match selector {
            "layoutManagers" => Ok(DispatchValue::Objects(
                rt.wave2.textkit.storages[&object].layout_managers.clone(),
            )),
            "addLayoutManager:" => (|| {
                let manager = arg::object_at(args, 0, selector)?;
                let storage = rt.wave2.textkit.storages.get_mut(&object).unwrap();
                if !storage.layout_managers.contains(&manager) {
                    storage.layout_managers.push(manager);
                }
                if let Some(state) = rt.wave2.textkit.layout_managers.get_mut(&manager) {
                    state.storage = object;
                }
                Ok(DispatchValue::Void)
            })(),
            "removeLayoutManager:" => (|| {
                let manager = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.storages.get_mut(&object).unwrap().layout_managers.retain(|m| *m != manager);
                Ok(DispatchValue::Void)
            })(),
            "edited:range:changeInLength:" => (|| {
                let _mask = arg::int_at(args, 0, selector)?;
                let _range = arg::range_at(args, 1, selector)?;
                let _delta = arg::int_at(args, 2, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "processEditing" | "beginEditing" | "endEditing" => Ok(DispatchValue::Void),
            "invalidateAttributesInRange:" | "ensureAttributesAreFixedInRange:" => (|| {
                let _range = arg::range_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "fixesAttributesLazily" => Ok(DispatchValue::Int(0)),
            "setFixesAttributesLazily:" => (|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "setDelegate:" => (|| {
                let delegate = arg::ref_at(args, 0, selector)?;
                rt.wave2.textkit.storages.get_mut(&object).unwrap().delegate = delegate;
                Ok(DispatchValue::Void)
            })(),
            "delegate" => {
                let r = rt.wave2.textkit.storages[&object].delegate;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            }
            _ => return None,
        });
    }
    // NSLayoutManager
    if rt.wave2.textkit.layout_managers.contains_key(&object) {
        return Some(match selector {
            "textStorage" => Ok(DispatchValue::Object(rt.wave2.textkit.layout_managers[&object].storage)),
            "setTextStorage:" => (|| {
                let storage = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().storage = storage;
                if let Some(state) = rt.wave2.textkit.storages.get_mut(&storage) {
                    if !state.layout_managers.contains(&object) {
                        state.layout_managers.push(object);
                    }
                }
                Ok(DispatchValue::Void)
            })(),
            "textContainers" => Ok(DispatchValue::Objects(
                rt.wave2.textkit.layout_managers[&object].containers.clone(),
            )),
            "addTextContainer:" => (|| {
                let container = arg::object_at(args, 0, selector)?;
                let manager = rt.wave2.textkit.layout_managers.get_mut(&object).unwrap();
                if !manager.containers.contains(&container) {
                    manager.containers.push(container);
                }
                if let Some(state) = rt.wave2.textkit.containers.get_mut(&container) {
                    state.layout_manager = object;
                }
                Ok(DispatchValue::Void)
            })(),
            "removeTextContainerAtIndex:" => (|| {
                let index = arg::int_at(args, 0, selector)?;
                let manager = rt.wave2.textkit.layout_managers.get_mut(&object).unwrap();
                if index >= 0 && (index as usize) < manager.containers.len() {
                    manager.containers.remove(index as usize);
                }
                Ok(DispatchValue::Void)
            })(),
            "insertTextContainer:atIndex:" => (|| {
                let container = arg::object_at(args, 0, selector)?;
                let index = arg::int_at(args, 1, selector)?;
                let manager = rt.wave2.textkit.layout_managers.get_mut(&object).unwrap();
                let index = (index.max(0) as usize).min(manager.containers.len());
                manager.containers.insert(index, container);
                Ok(DispatchValue::Void)
            })(),
            "textContainerChangedGeometry:" => (|| {
                let _container = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "usedRectForTextContainer:" => (|| {
                let container = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Rect(used_rect(rt, object, container)))
            })(),
            "invalidateLayoutForCharacterRange:actualCharacterRange:"
            | "invalidateDisplayForCharacterRange:"
            | "ensureLayoutForCharacterRange:"
            | "ensureGlyphsForCharacterRange:"
            | "ensureGlyphsForGlyphRange:" => (|| {
                let _range = arg::range_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "ensureLayoutForTextContainer:" => (|| {
                let _container = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "ensureLayoutForBoundingRect:inTextContainer:" => (|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                let _container = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "glyphRangeForTextContainer:" => (|| {
                let container = arg::object_at(args, 0, selector)?;
                let lines = container_lines(rt, object, container);
                let total: usize = lines.iter().map(|(t, _, _)| t.chars().count()).sum();
                Ok(DispatchValue::Range(0, total as u64))
            })(),
            "characterRangeForGlyphRange:actualGlyphRange:"
            | "glyphRangeForCharacterRange:actualCharacterRange:" => (|| {
                let range = arg::range_at(args, 0, selector)?;
                Ok(DispatchValue::Range(range.0, range.1))
            })(),
            "boundingRectForGlyphRange:inTextContainer:" | "boundingRectForCharacterRange:inTextContainer:" => (|| {
                let range = arg::range_at(args, 0, selector)?;
                let container = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Rect(bounding_rect_for_range(rt, object, container, range)))
            })(),
            "lineFragmentRectForGlyphAtIndex:effectiveRange:"
            | "lineFragmentUsedRectForGlyphAtIndex:effectiveRange:" => (|| {
                let index = arg::int_at(args, 0, selector)?;
                let container = rt.wave2.textkit.layout_managers[&object]
                    .containers
                    .first()
                    .copied()
                    .unwrap_or(0);
                let lines = container_lines(rt, object, container);
                let mut offset = 0usize;
                for (text, rect, _) in &lines {
                    let count = text.chars().count();
                    if (index as usize) < offset + count.max(1) {
                        return Ok(DispatchValue::Rect(*rect));
                    }
                    offset += count;
                }
                Ok(DispatchValue::Rect(CGRect::new(0.0, 0.0, 0.0, 0.0)))
            })(),
            "extraLineFragmentRect" | "extraLineFragmentUsedRect" => {
                let container = rt.wave2.textkit.layout_managers[&object]
                    .containers
                    .first()
                    .copied()
                    .unwrap_or(0);
                let used = used_rect(rt, object, container);
                Ok(DispatchValue::Rect(CGRect::new(0.0, used.height(), 0.0, 0.0)))
            }
            "extraLineFragmentTextContainer" => Ok(DispatchValue::Object(
                rt.wave2.textkit.layout_managers[&object].containers.first().copied().unwrap_or(0),
            )),
            "textContainerForGlyphAtIndex:effectiveRange:"
            | "textContainerForGlyphAtIndex:effectiveRange:withoutAdditionalLayout:" => Ok(DispatchValue::Object(
                rt.wave2.textkit.layout_managers[&object].containers.first().copied().unwrap_or(0),
            )),
            "glyphIndexForPoint:inTextContainer:" | "glyphIndexForPoint:inTextContainer:fractionOfDistanceThroughGlyph:" => (|| {
                let point = arg::point_at(args, 0, selector)?;
                let container = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Int(glyph_index_for_point(rt, object, container, point) as u64))
            })(),
            "characterIndexForPoint:inTextContainer:fractionOfDistanceBetweenInsertionPoints:" => (|| {
                let point = arg::point_at(args, 0, selector)?;
                let container = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Int(glyph_index_for_point(rt, object, container, point) as u64))
            })(),
            "fractionOfDistanceThroughGlyphForPoint:inTextContainer:" => (|| {
                let _point = arg::point_at(args, 0, selector)?;
                let _container = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Double(0.0))
            })(),
            "locationForGlyphAtIndex:" => (|| {
                let index = arg::int_at(args, 0, selector)?;
                let container = rt.wave2.textkit.layout_managers[&object]
                    .containers
                    .first()
                    .copied()
                    .unwrap_or(0);
                let lines = container_lines(rt, object, container);
                let mut offset = 0usize;
                for (text, rect, font) in &lines {
                    let count = text.chars().count();
                    if (index as usize) < offset + count.max(1) {
                        let within = (index as usize).saturating_sub(offset);
                        let prefix: String = text.chars().take(within).collect();
                        return Ok(DispatchValue::Point(coregraphics::CGPoint::new(
                            rect.x() + font.measure_text(&prefix),
                            rect.y(),
                        )));
                    }
                    offset += count;
                }
                Ok(DispatchValue::Point(coregraphics::CGPoint::new(0.0, 0.0)))
            })(),
            "numberOfGlyphs" => {
                let container = rt.wave2.textkit.layout_managers[&object]
                    .containers
                    .first()
                    .copied()
                    .unwrap_or(0);
                let lines = container_lines(rt, object, container);
                let total: usize = lines.iter().map(|(t, _, _)| t.chars().count()).sum();
                Ok(DispatchValue::Int(total as u64))
            }
            "showsInvisibleCharacters" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].shows_invisible as u64)),
            "setShowsInvisibleCharacters:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().shows_invisible = value;
                Ok(DispatchValue::Void)
            })(),
            "showsControlCharacters" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].shows_control as u64)),
            "setShowsControlCharacters:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().shows_control = value;
                Ok(DispatchValue::Void)
            })(),
            "usesFontLeading" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].uses_font_leading as u64)),
            "setUsesFontLeading:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().uses_font_leading = value;
                Ok(DispatchValue::Void)
            })(),
            "hyphenationFactor" => Ok(DispatchValue::Double(rt.wave2.textkit.layout_managers[&object].hyphenation_factor as f64)),
            "setHyphenationFactor:" => (|| {
                let value = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().hyphenation_factor = value;
                Ok(DispatchValue::Void)
            })(),
            "allowsNonContiguousLayout" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].allows_non_contiguous as u64)),
            "setAllowsNonContiguousLayout:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().allows_non_contiguous = value;
                Ok(DispatchValue::Void)
            })(),
            "hasNonContiguousLayout" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].allows_non_contiguous as u64)),
            "backgroundLayoutEnabled" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].background_layout_enabled as u64)),
            "setBackgroundLayoutEnabled:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().background_layout_enabled = value;
                Ok(DispatchValue::Void)
            })(),
            "limitsLayoutForSuspiciousContents" => Ok(DispatchValue::Int(rt.wave2.textkit.layout_managers[&object].limits_suspicious as u64)),
            "setLimitsLayoutForSuspiciousContents:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().limits_suspicious = value;
                Ok(DispatchValue::Void)
            })(),
            "delegate" => {
                let r = rt.wave2.textkit.layout_managers[&object].delegate;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            }
            "setDelegate:" => (|| {
                let delegate = arg::ref_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers.get_mut(&object).unwrap().delegate = delegate;
                Ok(DispatchValue::Void)
            })(),
            "drawBackgroundForGlyphRange:atPoint:" => (|| {
                let _range = arg::range_at(args, 0, selector)?;
                let _point = arg::point_at(args, 1, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "drawGlyphsForGlyphRange:atPoint:" => (|| {
                let _range = arg::range_at(args, 0, selector)?;
                let point = arg::point_at(args, 1, selector)?;
                let container = rt.wave2.textkit.layout_managers[&object]
                    .containers
                    .first()
                    .copied()
                    .unwrap_or(0);
                let lines = container_lines(rt, object, container);
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    for (text, rect, font) in &lines {
                        ctx.draw_text(
                            text,
                            coregraphics::CGPoint::new(point.x + rect.x(), point.y + rect.y()),
                            font,
                            CGColor::black(),
                        );
                    }
                }
                Ok(DispatchValue::Void)
            })(),
            "fillBackgroundRectArray:count:forCharacterRange:color:" => (|| {
                let _count = arg::int_at(args, 1, selector).unwrap_or(0);
                let _range = arg::range_at(args, 2, selector).unwrap_or((0, 0));
                let _color = arg::object_at(args, 3, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })(),
            "drawStrikethroughForGlyphRange:strikethroughType:baselineOffset:lineFragmentRect:lineFragmentGlyphRange:containerOrigin:"
            | "drawUnderlineForGlyphRange:underlineType:baselineOffset:lineFragmentRect:lineFragmentGlyphRange:containerOrigin:" => (|| {
                let _range = arg::range_at(args, 0, selector)?;
                let _type = arg::int_at(args, 1, selector)?;
                let _offset = arg::number_at(args, 2, selector)?;
                let rect = arg::rect_at(args, 3, selector)?;
                let _glyph_range = arg::range_at(args, 4, selector)?;
                let origin = arg::point_at(args, 5, selector)?;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    ctx.stroke_line(
                        coregraphics::CGPoint::new(origin.x + rect.x(), origin.y + rect.y() + rect.height()),
                        coregraphics::CGPoint::new(origin.x + rect.max_x(), origin.y + rect.y() + rect.height()),
                    );
                }
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    // NSTextContainer
    if rt.wave2.textkit.containers.contains_key(&object) {
        return Some(match selector {
            "initWithSize:" => (|| {
                let size = arg::size_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().size = size;
                Ok(DispatchValue::Object(object))
            })(),
            "initWithCoder:" => Ok(DispatchValue::Object(object)),
            "setSize:" => (|| {
                let size = arg::size_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().size = size;
                Ok(DispatchValue::Void)
            })(),
            "size" => Ok(DispatchValue::Size(rt.wave2.textkit.containers[&object].size)),
            "setWidthTracksTextView:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().width_tracks_view = value;
                Ok(DispatchValue::Void)
            })(),
            "widthTracksTextView" => Ok(DispatchValue::Int(rt.wave2.textkit.containers[&object].width_tracks_view as u64)),
            "setHeightTracksTextView:" => (|| {
                let value = arg::bool_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().height_tracks_view = value;
                Ok(DispatchValue::Void)
            })(),
            "heightTracksTextView" => Ok(DispatchValue::Int(rt.wave2.textkit.containers[&object].height_tracks_view as u64)),
            "setLineFragmentPadding:" => (|| {
                let value = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().line_fragment_padding = value;
                Ok(DispatchValue::Void)
            })(),
            "lineFragmentPadding" => Ok(DispatchValue::Double(rt.wave2.textkit.containers[&object].line_fragment_padding as f64)),
            "setMaximumNumberOfLines:" => (|| {
                let value = arg::int_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().maximum_lines = value;
                Ok(DispatchValue::Void)
            })(),
            "maximumNumberOfLines" => Ok(DispatchValue::Int(rt.wave2.textkit.containers[&object].maximum_lines as u64)),
            "setLineBreakMode:" => (|| {
                let value = arg::int_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().line_break_mode = value;
                Ok(DispatchValue::Void)
            })(),
            "lineBreakMode" => Ok(DispatchValue::Int(rt.wave2.textkit.containers[&object].line_break_mode as u64)),
            "layoutManager" => Ok(DispatchValue::Object(rt.wave2.textkit.containers[&object].layout_manager)),
            "setLayoutManager:" => (|| {
                let manager = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().layout_manager = manager;
                Ok(DispatchValue::Void)
            })(),
            "textView" => Ok(DispatchValue::Object(rt.wave2.textkit.containers[&object].text_view)),
            "setTextView:" => (|| {
                let view = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.containers.get_mut(&object).unwrap().text_view = view;
                Ok(DispatchValue::Void)
            })(),
            "setExclusionPaths:" => (|| {
                let _paths = arg::objects_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "exclusionPaths" => Ok(DispatchValue::Objects(Vec::new())),
            "lineFragmentRectForProposedRect:atIndex:writingDirection:remainingRect:" => (|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let _index = arg::int_at(args, 1, selector)?;
                let _direction = arg::int_at(args, 2, selector)?;
                let container = &rt.wave2.textkit.containers[&object];
                let width = (container.size.width - container.line_fragment_padding * 2.0).max(0.0);
                Ok(DispatchValue::Rect(CGRect::new(
                    container.line_fragment_padding,
                    rect.y(),
                    width,
                    rect.height(),
                )))
            })(),
            "isSimpleRectangularTextContainer" => Ok(DispatchValue::Int(1)),
            _ => return None,
        });
    }
    // NSTextContentStorage
    if rt.wave2.textkit.content_storages.contains_key(&object) {
        return Some(match selector {
            "textLayoutManagers" => Ok(DispatchValue::Objects(
                rt.wave2.textkit.content_storages[&object].layout_managers.clone(),
            )),
            "addTextLayoutManager:" => (|| {
                let manager = arg::object_at(args, 0, selector)?;
                let storage = rt.wave2.textkit.content_storages.get_mut(&object).unwrap();
                if !storage.layout_managers.contains(&manager) {
                    storage.layout_managers.push(manager);
                }
                if let Some(state) = rt.wave2.textkit.layout_managers2.get_mut(&manager) {
                    state.content_storage = object;
                }
                Ok(DispatchValue::Void)
            })(),
            "removeTextLayoutManager:" => (|| {
                let manager = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.content_storages.get_mut(&object).unwrap().layout_managers.retain(|m| *m != manager);
                Ok(DispatchValue::Void)
            })(),
            "delegate" => {
                let r = rt.wave2.textkit.content_storages[&object].delegate;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            }
            "setDelegate:" => (|| {
                let delegate = arg::ref_at(args, 0, selector)?;
                rt.wave2.textkit.content_storages.get_mut(&object).unwrap().delegate = delegate;
                Ok(DispatchValue::Void)
            })(),
            "textStorage" => Ok(DispatchValue::Object(object)),
            "setTextStorage:" => (|| {
                let _storage = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "automaticallySynchronizesToBackingStore" => Ok(DispatchValue::Int(1)),
            "setAutomaticallySynchronizesToBackingStore:" => (|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "synchronizeToBackingStore:" => (|| {
                let _range = arg::object_at(args, 0, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })(),
            "performEditingTransaction:" => (|| {
                let _block = arg::object_at(args, 0, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    // NSTextLayoutManager
    if rt.wave2.textkit.layout_managers2.contains_key(&object) {
        return Some(match selector {
            "textContentStorage" => Ok(DispatchValue::Object(rt.wave2.textkit.layout_managers2[&object].content_storage)),
            "setTextContentStorage:" => (|| {
                let storage = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers2.get_mut(&object).unwrap().content_storage = storage;
                Ok(DispatchValue::Void)
            })(),
            "textContainer" => Ok(DispatchValue::Object(rt.wave2.textkit.layout_managers2[&object].container)),
            "setTextContainer:" => (|| {
                let container = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers2.get_mut(&object).unwrap().container = container;
                Ok(DispatchValue::Void)
            })(),
            "delegate" => {
                let r = rt.wave2.textkit.layout_managers2[&object].delegate;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            }
            "setDelegate:" => (|| {
                let delegate = arg::ref_at(args, 0, selector)?;
                rt.wave2.textkit.layout_managers2.get_mut(&object).unwrap().delegate = delegate;
                Ok(DispatchValue::Void)
            })(),
            "usageBoundsForTextContainer" => {
                let container = rt.wave2.textkit.layout_managers2[&object].container;
                let storage = rt.wave2.textkit.layout_managers2[&object].content_storage;
                let runs = rt
                    .wave2
                    .textkit
                    .content_storages
                    .get(&storage)
                    .map(|s| s.runs.clone())
                    .unwrap_or_default();
                let container_state = rt
                    .wave2
                    .textkit
                    .containers
                    .get(&container)
                    .cloned()
                    .unwrap_or_default();
                let lines = textkit_lines(&runs, &container_state);
                let height = lines.last().map(|(_, r, _)| r.max_y()).unwrap_or(0.0);
                let width = lines.iter().map(|(_, r, _)| r.max_x()).fold(0.0f32, f32::max);
                Ok(DispatchValue::Rect(CGRect::new(0.0, 0.0, width, height)))
            }
            "ensureLayoutForRange:" | "invalidateLayoutForRange:" | "invalidateLayoutForLocation:" => (|| {
                let _range = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "ensureLayoutForBounds:" => (|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "textLayoutFragmentForLocation:" | "textLayoutFragmentForPoint:" => {
                let handle = rt.alloc_aux("NSTextLayoutFragment");
                rt.wave2.textkit.elements.entry(handle).or_default();
                Ok(DispatchValue::Object(handle))
            }
            "enumerateTextLayoutFragmentsFromLocation:options:usingBlock:" => (|| {
                let _location = arg::object_at(args, 0, selector)?;
                let _options = arg::int_at(args, 1, selector)?;
                let _block = arg::object_at(args, 2, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })(),
            "renderingSurfaceBounds" => Ok(DispatchValue::Rect(CGRect::new(0.0, 0.0, 390.0, 844.0))),
            "limitsLayoutForSuspiciousContents" => Ok(DispatchValue::Int(0)),
            "setLimitsLayoutForSuspiciousContents:" => (|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "textViewportLayoutController" => Ok(DispatchValue::Object(0)),
            "replaceContentsInRange:withTextElements:" => (|| {
                let _range = arg::object_at(args, 0, selector)?;
                let _elements = arg::objects_at(args, 1, selector).unwrap_or_default();
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    // NSTextRange / NSTextLocation
    if let Some((start, end)) = rt.wave2.textkit.ranges.get(&object).copied() {
        return Some(match selector {
            "location" => {
                let handle = rt.alloc_aux("NSTextLocation");
                rt.wave2.textkit.locations.insert(handle, start);
                Ok(DispatchValue::Object(handle))
            }
            "endLocation" => {
                let handle = rt.alloc_aux("NSTextLocation");
                rt.wave2.textkit.locations.insert(handle, end);
                Ok(DispatchValue::Object(handle))
            }
            "isEmpty" => Ok(DispatchValue::Int((start == end) as u64)),
            "containsLocation:" => (|| {
                let location = arg::object_at(args, 0, selector)?;
                let value = rt.wave2.textkit.locations.get(&location).copied().unwrap_or(0);
                Ok(DispatchValue::Int((value >= start && value < end) as u64))
            })(),
            "intersectsWithTextRange:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let (o_start, o_end) = rt.wave2.textkit.ranges.get(&other).copied().unwrap_or((0, 0));
                Ok(DispatchValue::Int((start < o_end && o_start < end) as u64))
            })(),
            "containsRange:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let (o_start, o_end) = rt.wave2.textkit.ranges.get(&other).copied().unwrap_or((0, 0));
                Ok(DispatchValue::Int((o_start >= start && o_end <= end) as u64))
            })(),
            "textRangeByIntersectingWithTextRange:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let (o_start, o_end) = rt.wave2.textkit.ranges.get(&other).copied().unwrap_or((0, 0));
                let new_start = start.max(o_start);
                let new_end = end.min(o_end);
                if new_start >= new_end {
                    return Ok(DispatchValue::Object(0));
                }
                let handle = rt.alloc_aux("NSTextRange");
                rt.wave2.textkit.ranges.insert(handle, (new_start, new_end));
                Ok(DispatchValue::Object(handle))
            })(),
            "initWithLocation:endLocation:" => (|| {
                let start_handle = arg::object_at(args, 0, selector)?;
                let end_handle = arg::object_at(args, 1, selector)?;
                let start = rt.wave2.textkit.locations.get(&start_handle).copied().unwrap_or(0);
                let end = rt.wave2.textkit.locations.get(&end_handle).copied().unwrap_or(0);
                rt.wave2.textkit.ranges.insert(object, (start, end));
                Ok(DispatchValue::Object(object))
            })(),
            _ => return None,
        });
    }
    if let Some(value) = rt.wave2.textkit.locations.get(&object).copied() {
        return Some(match selector {
            "compare:" => (|| {
                let other = arg::object_at(args, 0, selector)?;
                let other_value = rt.wave2.textkit.locations.get(&other).copied().unwrap_or(0);
                let result = match value.cmp(&other_value) {
                    std::cmp::Ordering::Less => -1i64,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                };
                Ok(DispatchValue::Int(result as u64))
            })(),
            _ => return None,
        });
    }
    // NSShadow
    if rt.wave2.textkit.shadows.contains_key(&object) {
        return Some(match selector {
            "setShadowOffset:" => (|| {
                let size = arg::size_at(args, 0, selector)?;
                rt.wave2.textkit.shadows.get_mut(&object).unwrap().offset = (size.width, size.height);
                Ok(DispatchValue::Void)
            })(),
            "shadowOffset" => {
                let offset = rt.wave2.textkit.shadows[&object].offset;
                Ok(DispatchValue::Size(CGSize::new(offset.0, offset.1)))
            }
            "setShadowBlurRadius:" => (|| {
                let radius = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.textkit.shadows.get_mut(&object).unwrap().blur_radius = radius;
                Ok(DispatchValue::Void)
            })(),
            "shadowBlurRadius" => Ok(DispatchValue::Double(rt.wave2.textkit.shadows[&object].blur_radius as f64)),
            "setShadowColor:" => (|| {
                let handle = arg::object_at(args, 0, selector)?;
                let color = if handle == 0 {
                    None
                } else {
                    Some(rt.resolve_color(handle, 1).ok_or(UIKitError::UnknownObject(handle))?)
                };
                rt.wave2.textkit.shadows.get_mut(&object).unwrap().color = color;
                Ok(DispatchValue::Void)
            })(),
            "shadowColor" => (|| {
                match rt.wave2.textkit.shadows[&object].color {
                    Some(color) => Ok(DispatchValue::Object(rt.register_color(color))),
                    None => Ok(DispatchValue::Object(0)),
                }
            })(),
            _ => return None,
        });
    }
    // NSTextAttachment
    if rt.wave2.textkit.attachments.contains_key(&object) {
        return Some(match selector {
            "initWithData:ofType:" => (|| {
                let data = arg::data_at(args, 0, selector)?;
                let file_type = arg::text_at(args, 1, selector).unwrap_or_default();
                let state = rt.wave2.textkit.attachments.get_mut(&object).unwrap();
                state.data = data;
                state.file_type = file_type;
                Ok(DispatchValue::Object(object))
            })(),
            "initWithImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.attachments.get_mut(&object).unwrap().image = image;
                Ok(DispatchValue::Object(object))
            })(),
            "initWithFileWrapper:" => (|| {
                let _wrapper = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Object(object))
            })(),
            "image" => Ok(DispatchValue::Object(rt.wave2.textkit.attachments[&object].image)),
            "setImage:" => (|| {
                let image = arg::object_at(args, 0, selector)?;
                rt.wave2.textkit.attachments.get_mut(&object).unwrap().image = image;
                Ok(DispatchValue::Void)
            })(),
            "bounds" => Ok(DispatchValue::Rect(rt.wave2.textkit.attachments[&object].bounds)),
            "setBounds:" => (|| {
                let bounds = arg::rect_at(args, 0, selector)?;
                rt.wave2.textkit.attachments.get_mut(&object).unwrap().bounds = bounds;
                Ok(DispatchValue::Void)
            })(),
            "contents" => Ok(DispatchValue::Data(rt.wave2.textkit.attachments[&object].data.clone())),
            "setContents:" => (|| {
                let data = arg::data_at(args, 0, selector)?;
                rt.wave2.textkit.attachments.get_mut(&object).unwrap().data = data;
                Ok(DispatchValue::Void)
            })(),
            "fileType" => Ok(DispatchValue::Text(rt.wave2.textkit.attachments[&object].file_type.clone())),
            "setFileType:" => (|| {
                let file_type = arg::text_at(args, 0, selector)?;
                rt.wave2.textkit.attachments.get_mut(&object).unwrap().file_type = file_type;
                Ok(DispatchValue::Void)
            })(),
            "fileWrapper" => Ok(DispatchValue::Object(0)),
            "setFileWrapper:" => (|| {
                let _wrapper = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "imageForBounds:textContainer:characterIndex:" => Ok(DispatchValue::Object(
                rt.wave2.textkit.attachments[&object].image,
            )),
            _ => return None,
        });
    }
    // NSTextLayoutFragment / NSTextLineFragment
    if rt.wave2.textkit.elements.contains_key(&object) {
        return Some(match selector {
            "layoutFragmentFrame" | "typographicBounds" | "renderingSurfaceBounds" => {
                let element = &rt.wave2.textkit.elements[&object];
                let font = element
                    .runs
                    .first()
                    .and_then(|r| r.font.clone())
                    .unwrap_or_else(|| CGFont::test_font(17.0));
                let text: String = element.runs.iter().map(|r| r.text.clone()).collect();
                Ok(DispatchValue::Rect(CGRect::new(
                    0.0,
                    0.0,
                    font.measure_text(&text),
                    font.line_height(),
                )))
            }
            "textElement" => Ok(DispatchValue::Object(object)),
            "textLineFragments" => Ok(DispatchValue::Objects(vec![object])),
            "state" => Ok(DispatchValue::Int(2)),
            "drawAtPoint:inContext:" => (|| {
                let point = arg::point_at(args, 0, selector)?;
                if let Some(ctx) = rt.wave2.graphics_stack.last_mut() {
                    let element = rt.wave2.textkit.elements[&object].clone();
                    let text: String = element.runs.iter().map(|r| r.text.clone()).collect();
                    let font = element
                        .runs
                        .first()
                        .and_then(|r| r.font.clone())
                        .unwrap_or_else(|| CGFont::test_font(17.0));
                    ctx.draw_text(&text, point, &font, CGColor::black());
                }
                Ok(DispatchValue::Void)
            })(),
            "rangeInElement" => Ok(DispatchValue::Object(0)),
            "textAttachmentViewProviderForLocation:create:" => Ok(DispatchValue::Object(0)),
            "attributedString" => Ok(DispatchValue::Attributed(
                rt.wave2.textkit.elements[&object].runs.clone(),
            )),
            "paragraphStyle" => {
                let existing = rt.wave2.textkit.elements[&object].paragraph_style;
                if existing != 0 {
                    Ok(DispatchValue::Object(existing))
                } else {
                    let handle = rt.alloc_aux("NSParagraphStyle");
                    rt.wave2
                        .textkit
                        .paragraph_styles
                        .insert(handle, ParagraphStyleState::default());
                    rt.wave2.textkit.elements.get_mut(&object).unwrap().paragraph_style = handle;
                    Ok(DispatchValue::Object(handle))
                }
            }
            "glyphOrigin" => Ok(DispatchValue::Point(coregraphics::CGPoint::new(0.0, 0.0))),
            "characterRange" => Ok(DispatchValue::Object(0)),
            "isTruncated" => Ok(DispatchValue::Int(0)),
            _ => return None,
        });
    }
    // NSTextList
    if rt.wave2.textkit.lists.contains_key(&object) {
        return Some(match selector {
            "initWithMarkerFormat:options:" => (|| {
                let format = arg::text_at(args, 0, selector)?;
                let options = arg::int_at(args, 1, selector)? as u64;
                rt.wave2.textkit.lists.insert(object, (format, options));
                Ok(DispatchValue::Object(object))
            })(),
            "markerFormat" => Ok(DispatchValue::Text(rt.wave2.textkit.lists[&object].0.clone())),
            "listOptions" => Ok(DispatchValue::Int(rt.wave2.textkit.lists[&object].1)),
            "startingItemNumber" => Ok(DispatchValue::Int(1)),
            "setStartingItemNumber:" => (|| {
                let _number = arg::int_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "markerForItemNumber:" => (|| {
                let number = arg::int_at(args, 0, selector)?;
                let format = rt.wave2.textkit.lists[&object].0.clone();
                Ok(DispatchValue::Text(format.replace("{decimal}", &number.to_string())))
            })(),
            _ => return None,
        });
    }
    // NSTextBlock
    if rt.wave2.textkit.blocks.contains_key(&object) {
        return Some(match selector {
            "backgroundColor" => Ok(DispatchValue::Object(0)),
            "setBackgroundColor:" => (|| {
                let _color = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "contentWidth" => Ok(DispatchValue::Double(rt.wave2.textkit.blocks[&object].0 as f64)),
            "setContentWidth:" => (|| {
                let width = arg::number_at(args, 0, selector)? as f32;
                rt.wave2.textkit.blocks.get_mut(&object).unwrap().0 = width;
                Ok(DispatchValue::Void)
            })(),
            "contentWidthValueType" => Ok(DispatchValue::Int(0)),
            "setContentWidthValueType:" => (|| {
                let _type = arg::int_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "valueForDimension:" => Ok(DispatchValue::Double(0.0)),
            "setValue:type:forDimension:" => (|| {
                let _value = arg::number_at(args, 0, selector)?;
                let _type = arg::int_at(args, 1, selector)?;
                let _dimension = arg::int_at(args, 2, selector)?;
                Ok(DispatchValue::Void)
            })(),
            "initWithTable:startingRow:rowSpan:startingColumn:columnSpan:" => (|| {
                let table = arg::object_at(args, 0, selector)?;
                let row = arg::int_at(args, 1, selector)?;
                let row_span = arg::int_at(args, 2, selector)?;
                let column = arg::int_at(args, 3, selector)?;
                let column_span = arg::int_at(args, 4, selector)?;
                rt.wave2.textkit.table_blocks.insert(
                    object,
                    TableBlockState {
                        table,
                        starting_row: row,
                        row_span,
                        starting_column: column,
                        column_span,
                    },
                );
                Ok(DispatchValue::Object(object))
            })(),
            "table" => Ok(DispatchValue::Object(
                rt.wave2.textkit.table_blocks.get(&object).map(|t| t.table).unwrap_or(0),
            )),
            "startingRow" => Ok(DispatchValue::Int(
                rt.wave2.textkit.table_blocks.get(&object).map(|t| t.starting_row as u64).unwrap_or(0),
            )),
            "rowSpan" => Ok(DispatchValue::Int(
                rt.wave2.textkit.table_blocks.get(&object).map(|t| t.row_span as u64).unwrap_or(1),
            )),
            "startingColumn" => Ok(DispatchValue::Int(
                rt.wave2.textkit.table_blocks.get(&object).map(|t| t.starting_column as u64).unwrap_or(0),
            )),
            "columnSpan" => Ok(DispatchValue::Int(
                rt.wave2.textkit.table_blocks.get(&object).map(|t| t.column_span as u64).unwrap_or(1),
            )),
            "widthForLayer:" => Ok(DispatchValue::Double(0.0)),
            "setWidth:type:forLayer:" => (|| {
                let _value = arg::number_at(args, 0, selector)?;
                let _type = arg::int_at(args, 1, selector)?;
                let _layer = arg::int_at(args, 2, selector)?;
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    // NSTextViewportLayoutController
    if rt.wave2.textkit.viewport_controllers.contains_key(&object) {
        return Some(match selector {
            "viewportBounds" => Ok(DispatchValue::Rect(
                rt.wave2.textkit.viewport_controllers[&object].bounds,
            )),
            "setViewportBounds:" => (|| {
                let bounds = arg::rect_at(args, 0, selector)?;
                rt.wave2.textkit.viewport_controllers.get_mut(&object).unwrap().bounds = bounds;
                Ok(DispatchValue::Void)
            })(),
            "textLayoutManager" => Ok(DispatchValue::Object(
                rt.wave2.textkit.viewport_controllers[&object].layout_manager,
            )),
            "delegate" => {
                let r = rt.wave2.textkit.viewport_controllers[&object].delegate;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            }
            "setDelegate:" => (|| {
                let delegate = arg::ref_at(args, 0, selector)?;
                rt.wave2.textkit.viewport_controllers.get_mut(&object).unwrap().delegate = delegate;
                Ok(DispatchValue::Void)
            })(),
            "relayoutViewport" | "layoutViewport" => Ok(DispatchValue::Void),
            "viewportRange" => {
                let manager = rt.wave2.textkit.viewport_controllers[&object].layout_manager;
                let storage = rt
                    .wave2
                    .textkit
                    .layout_managers2
                    .get(&manager)
                    .map(|m| m.content_storage)
                    .unwrap_or(0);
                let length = rt
                    .wave2
                    .textkit
                    .content_storages
                    .get(&storage)
                    .map(|s| s.runs.iter().map(|r| r.text.chars().count() as u64).sum())
                    .unwrap_or(0);
                let range = rt.alloc_aux("NSTextRange");
                rt.wave2.textkit.ranges.insert(range, (0, length));
                Ok(DispatchValue::Object(range))
            }
            "adjustViewportByVerticalOffset:" => (|| {
                let offset = arg::number_at(args, 0, selector)? as f32;
                let state = rt.wave2.textkit.viewport_controllers.get_mut(&object).unwrap();
                state.bounds.origin.y += offset;
                Ok(DispatchValue::Void)
            })(),
            _ => return None,
        });
    }
    None
}

fn container_lines(
    rt: &UIKitRuntime,
    manager: u64,
    container: u64,
) -> Vec<(String, CGRect, CGFont)> {
    let storage = rt
        .wave2
        .textkit
        .layout_managers
        .get(&manager)
        .map(|m| m.storage)
        .unwrap_or(0);
    let runs = rt
        .wave2
        .textkit
        .storages
        .get(&storage)
        .map(|s| s.runs.clone())
        .unwrap_or_default();
    let container_state = rt
        .wave2
        .textkit
        .containers
        .get(&container)
        .cloned()
        .unwrap_or_default();
    textkit_lines(&runs, &container_state)
}

fn used_rect(rt: &UIKitRuntime, manager: u64, container: u64) -> CGRect {
    let lines = container_lines(rt, manager, container);
    let height = lines.last().map(|(_, r, _)| r.max_y()).unwrap_or(0.0);
    let width = lines.iter().map(|(_, r, _)| r.max_x()).fold(0.0f32, f32::max);
    CGRect::new(0.0, 0.0, width, height)
}

fn rect_union(a: CGRect, b: CGRect) -> CGRect {
    let x = a.x().min(b.x());
    let y = a.y().min(b.y());
    CGRect::new(x, y, a.max_x().max(b.max_x()) - x, a.max_y().max(b.max_y()) - y)
}

fn bounding_rect_for_range(
    rt: &UIKitRuntime,
    manager: u64,
    container: u64,
    range: (u64, u64),
) -> CGRect {
    let lines = container_lines(rt, manager, container);
    let mut offset = 0usize;
    let mut result: Option<CGRect> = None;
    for (text, rect, _) in &lines {
        let count = text.chars().count();
        let line_start = offset;
        let line_end = offset + count;
        if line_end > range.0 as usize && line_start < (range.0 + range.1) as usize {
            result = Some(match result {
                None => *rect,
                Some(existing) => rect_union(existing, *rect),
            });
        }
        offset += count;
    }
    result.unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
}

fn glyph_index_for_point(rt: &UIKitRuntime, manager: u64, container: u64, point: coregraphics::CGPoint) -> usize {
    let lines = container_lines(rt, manager, container);
    let mut offset = 0usize;
    for (text, rect, font) in &lines {
        if point.y < rect.max_y() {
            let mut x = rect.x();
            for (index, ch) in text.chars().enumerate() {
                let advance = font.advance(ch);
                if point.x < x + advance / 2.0 {
                    return offset + index;
                }
                x += advance;
            }
            return offset + text.chars().count();
        }
        offset += text.chars().count();
    }
    offset
}

/// Text state for a freshly allocated view.
pub fn setup_view_state(rt: &mut UIKitRuntime, view: ViewId, class_name: &str) {
    match class_name {
        "UILabel" => {
            rt.wave2.label_ext.entry(view).or_default();
            rt.labels.entry(view).or_insert_with(|| crate::UILabel {
                view,
                text: String::new(),
                font: coregraphics::CGFont::test_font(17.0),
                text_color: coregraphics::CGColor::black(),
                number_of_lines: 1,
                text_alignment: 0,
            });
        }
        "UIImageView" => {
            rt.wave2.image_view_ext.entry(view).or_default();
        }
        _ => {}
    }
}

/// Text state for a freshly allocated aux object.
pub fn setup_aux_state(rt: &mut UIKitRuntime, handle: u64, class_name: &str) {
    match class_name {
        "UIFontDescriptor" => {
            rt.wave2.descriptors.entry(handle).or_default();
        }
        "UIImageSymbolConfiguration" => {
            rt.wave2.symbol_configs.insert(handle, rt.default_symbol_config());
        }
        "NSTextStorage" => {
            rt.wave2.textkit.storages.entry(handle).or_default();
        }
        "NSLayoutManager" => {
            rt.wave2.textkit.layout_managers.entry(handle).or_default();
        }
        "NSTextContainer" => {
            rt.wave2.textkit.containers.entry(handle).or_default();
        }
        "NSTextContentStorage" => {
            rt.wave2.textkit.content_storages.entry(handle).or_default();
        }
        "NSTextLayoutManager" => {
            rt.wave2.textkit.layout_managers2.entry(handle).or_default();
        }
        "NSTextRange" => {
            rt.wave2.textkit.ranges.insert(handle, (0, 0));
        }
        "NSTextLocation" => {
            rt.wave2.textkit.locations.insert(handle, 0);
        }
        "NSShadow" => {
            rt.wave2.textkit.shadows.entry(handle).or_default();
        }
        "NSTextAttachment" => {
            rt.wave2.textkit.attachments.entry(handle).or_default();
        }
        "NSTextList" => {
            rt.wave2.textkit.lists.insert(handle, (String::new(), 0));
        }
        "NSTextBlock" | "NSTextTableBlock" => {
            rt.wave2.textkit.blocks.insert(handle, (0.0, 0.0, 0.0));
        }
        "NSTextLayoutFragment" | "NSTextLineFragment" | "NSTextParagraph" => {
            rt.wave2.textkit.elements.entry(handle).or_default();
        }
        "NSTextViewportLayoutController" => {
            rt.wave2
                .textkit
                .viewport_controllers
                .entry(handle)
                .or_default();
        }
        "NSParagraphStyle" => {
            rt.wave2
                .textkit
                .paragraph_styles
                .entry(handle)
                .or_default();
        }
        _ => {}
    }
}

#[cfg(test)]
mod symbol_tests {
    use super::*;
    use crate::wave2::{image_point_size, SymbolConfig};
    use crate::UIKitRuntime;

    fn ink(image: &coregraphics::CGImage) -> usize {
        image.pixels().chunks_exact(4).filter(|px| px[3] > 0).count()
    }

    fn render(name: &str) -> coregraphics::CGImage {
        render_symbol(name, 17.0, 0.0).unwrap_or_else(|| panic!("{name} renders"))
    }

    fn point_size(image: &coregraphics::CGImage) -> (f32, f32) {
        (image.width as f32 / 3.0, image.height as f32 / 3.0)
    }

    #[test]
    fn gearshape_renders() {
        assert!(render_symbol("gearshape", 17.0, 0.0).is_some());
        assert!(render_symbol("house.fill", 17.0, 0.0).is_some());
    }

    #[test]
    fn fill_component_detection() {
        // Suffix, mid-name, and leading fill components count.
        assert!(symbol_is_filled("heart.fill"));
        assert!(symbol_is_filled("star.circle.fill"));
        assert!(symbol_is_filled("heart.fill.circle"));
        assert!(symbol_is_filled("fill"));
        // No fill component, or a component that merely
        // contains the letters, does not.
        assert!(!symbol_is_filled("heart"));
        assert!(!symbol_is_filled("heart.circle"));
        assert!(!symbol_is_filled("heart.filling"));
        assert!(!symbol_is_filled(""));
    }

    #[test]
    fn base_name_resolution() {
        assert_eq!(symbol_base_name("heart.fill"), "heart");
        assert_eq!(symbol_base_name("star.circle.fill"), "star.circle");
        assert_eq!(symbol_base_name("heart.fill.circle"), "heart.circle");
        assert_eq!(symbol_base_name("heart"), "heart");
        assert_eq!(symbol_base_name("fill"), "");
        // Badge forms resolve to their base glyph.
        assert_eq!(resolve_symbol_glyph("star.circle").as_deref(), Some("star"));
        assert_eq!(resolve_symbol_glyph("heart.circle").as_deref(), Some("heart.circle"));
        assert_eq!(resolve_symbol_glyph("bell.badge").as_deref(), Some("bell"));
        assert_eq!(
            resolve_symbol_glyph("person.crop.circle").as_deref(),
            Some("person.crop.circle")
        );
        // A trailing component that is not a badge modifier
        // does not resolve, and unknown names stay unknown.
        assert_eq!(resolve_symbol_glyph("star.foo"), None);
        assert_eq!(resolve_symbol_glyph("nosuch"), None);
        assert!(render_symbol("nosuch.fill", 17.0, 0.0).is_none());
        assert!(render_symbol("star.foo", 17.0, 0.0).is_none());
    }

    #[test]
    fn mid_name_fill_renders_filled() {
        // heart.fill.circle: filled disc with the heart
        // knocked out, where the outlined form inks the heart.
        let filled = render("heart.fill.circle");
        let outlined = render("heart.circle");
        assert!(ink(&filled) > ink(&outlined));
        let center = |img: &coregraphics::CGImage| {
            img.pixel(img.width / 2, img.height / 2).map(|px| px[3]).unwrap_or(0)
        };
        assert_eq!(center(&filled), 0, "heart knocked out of the filled disc");
        assert!(center(&outlined) > 0, "heart inked on the outlined form");
        // star.circle.fill resolves to the star glyph, filled:
        // its center is inked where the outlined star's is
        // hollow, and it carries more ink overall.
        let star_filled = render("star.circle.fill");
        let star_outlined = render("star");
        assert!(ink(&star_filled) > ink(&star_outlined));
        assert!(center(&star_filled) > 0, "filled star center inked");
        assert_eq!(center(&star_outlined), 0, "outlined star center hollow");
    }

    #[test]
    fn star_box_is_ink_fit() {
        // The macOS measure for a default star: 14.5x14 pt.
        let (w, h) = point_size(&render("star"));
        assert!((w - 14.5).abs() <= 0.75, "star width {w} pt");
        assert!((h - 14.0).abs() <= 0.75, "star height {h} pt");
        // The box holds the ink with no padding: ink reaches
        // every edge of the cropped image.
        let star = render("star");
        let edge_ink = |img: &coregraphics::CGImage, x: usize, y: usize| {
            img.pixel(x, y).map(|px| px[3] > 0).unwrap_or(false)
        };
        assert!((0..star.height).any(|y| edge_ink(&star, 0, y)));
        assert!((0..star.height).any(|y| edge_ink(&star, star.width - 1, y)));
        assert!((0..star.width).any(|x| edge_ink(&star, x, 0)));
        assert!((0..star.width).any(|x| edge_ink(&star, x, star.height - 1)));
        // An off-center glyph stays whole and ink-fit: the
        // minus box is a thin line, not a square.
        let (mw, mh) = point_size(&render("minus"));
        assert!(mw > 10.0 && mh < 4.0, "minus box {mw}x{mh} pt");
    }

    #[test]
    fn filled_heart_has_more_than_twice_the_ink() {
        let outlined = ink(&render("heart"));
        let filled = ink(&render("heart.fill"));
        assert!(filled > outlined * 2, "filled {filled} vs outlined {outlined}");
        // Resizing keeps the filled form.
        let big_outlined = ink(&render_symbol("heart", 34.0, 0.0).unwrap());
        let big_filled = ink(&render_symbol("heart.fill", 34.0, 0.0).unwrap());
        assert!(big_filled > big_outlined * 2);
    }

    #[test]
    fn filled_forms_fill_closed_shapes() {
        // Symbols whose glyphs are closed shapes fill the
        // shape on the filled form instead of stroking it.
        for name in ["clock", "calendar", "eye", "rectangle", "cloud", "trash", "envelope"] {
            let outlined = ink(&render(name));
            let filled = ink(&render(&format!("{name}.fill")));
            assert!(filled > outlined, "{name}.fill ink {filled} vs {outlined}");
        }
        // The filled clock knocks its hands out: the center
        // pixel is clear, the outlined clock inks it.
        let clock = render("clock.fill");
        let center_alpha = clock
            .pixel(clock.width / 2, clock.height / 2)
            .map(|px| px[3])
            .unwrap_or(0);
        assert_eq!(center_alpha, 0);
    }

    fn symbol_size(rt: &mut UIKitRuntime, name: &str, config: SymbolConfig) -> (f32, f32) {
        let handle = rt.system_image(name, config).expect("symbol image");
        let size = image_point_size(&rt.wave2.images[&handle]);
        (size.width, size.height)
    }

    #[test]
    fn image_scale_scales_relative_to_the_em() {
        let mut rt = UIKitRuntime::new();
        let config = |scale: i64| SymbolConfig {
            point_size: 17.0,
            weight: 0.0,
            scale,
            font_handle: 0,
            text_style: String::new(),
        };
        let (mw, _) = symbol_size(&mut rt, "star", config(2));
        let (sw, _) = symbol_size(&mut rt, "star", config(1));
        let (lw, _) = symbol_size(&mut rt, "star", config(3));
        assert!((sw / mw - 0.75).abs() < 0.08, "small {sw} vs medium {mw}");
        assert!((lw / mw - 1.25).abs() < 0.08, "large {lw} vs medium {mw}");
    }

    #[test]
    fn body_font_gives_the_default_symbol() {
        let mut rt = UIKitRuntime::new();
        let default_config = rt.default_symbol_config();
        let default = symbol_size(&mut rt, "star", default_config);
        // .font(.body): a configuration carrying the body
        // text style, no explicit point size.
        let body = symbol_size(
            &mut rt,
            "star",
            SymbolConfig {
                point_size: 0.0,
                weight: 0.0,
                scale: 2,
                font_handle: 0,
                text_style: "UICTFontTextStyleBody".to_string(),
            },
        );
        assert_eq!(default, body);
        // A 17 pt font configuration matches too.
        let font = rt.register_font(CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false));
        let by_font = symbol_size(
            &mut rt,
            "star",
            SymbolConfig {
                point_size: 0.0,
                weight: 0.0,
                scale: 2,
                font_handle: font,
                text_style: String::new(),
            },
        );
        assert_eq!(default, by_font);
    }

    #[test]
    fn only_headline_is_weighted() {
        // SwiftUI text styles: regular except headline.
        assert!(text_style_metrics("headline").unwrap().1 > 0.0);
        for style in ["largeTitle", "title1", "title2", "title3", "subheadline", "body", "callout", "footnote", "caption1", "caption2"] {
            assert_eq!(text_style_metrics(style).unwrap().1, 0.0, "{style}");
        }
    }
}
