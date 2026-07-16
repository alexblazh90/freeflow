// Text → alpha-mask rasterizer for the island. GDI draws the label once
// (white on black, antialiased) into a DIB; the green channel becomes an
// alpha mask that island_render composites (plain or with Wispr's shimmer
// sweep). Figtree is loaded privately from assets/fonts so the label matches
// Wispr without installing the font system-wide.
use std::sync::Once;

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    AddFontResourceExW, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, TextOutW, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DIB_RGB_COLORS, FONT_CHARSET,
    FONT_OUTPUT_PRECISION, FR_PRIVATE, FW_M