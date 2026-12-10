/**
 * @file ui_cjk_font.h
 * @brief Accessors for the embedded Noto Sans SC and Noto Sans KR UI menu font subsets.
 *
 * Supplies CFF-flavored OpenType font bytes (`assets/fonts/NotoSansSC-ui.ttf` and
 * `assets/fonts/NotoSansKR-ui.ttf`, SIL OFL 1.1) to Dear ImGui's `stb_truetype` atlas builder so
 * CJK and Hangul UI labels render reliably when host system fonts are missing or CFF2-only.
 */
#pragma once

namespace nx::ui {

/**
 * @brief Return a pointer to the embedded Noto Sans SC menu subset bytes (`NotoSansSC-ui.ttf`).
 *
 * @param out_size Optional output receiving the byte length of the font buffer.
 * @return Read-only pointer to the embedded OpenType/CFF font bytes.
 */
const unsigned char* ui_cjk_ttf(int* out_size) noexcept;

/**
 * @brief Return a pointer to the embedded Noto Sans KR Hangul menu subset bytes (`NotoSansKR-ui.ttf`).
 *
 * @param out_size Optional output receiving the byte length of the font buffer.
 * @return Read-only pointer to the embedded OpenType/CFF font bytes.
 */
const unsigned char* ui_hangul_ttf(int* out_size) noexcept;

}  // namespace nx::ui
