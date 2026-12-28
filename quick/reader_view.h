#pragma once
// The reader owns a single immutable snapshot. The row index is recomputed
// only after a change of text, width, font size or DPI. Never measure a
// complete line with GDI: an input file can be one long line of tabs.
struct ReaderView {
    std::shared_ptr<quick_read::Content> data;
    struct Row { int line, offset, length; };
    std::vector<Row> rows;
    RECT track{}, thumb{};
    int first{}, visible{}, limit{}, lineHeight{1}, fontSize{16}, residual{};
    int layoutWidth{}, layoutFont{}, origin{}, start{};
    int ascii[128]{};
    bool draggingThumb{};
    bool isFolder() const { return data && data->kind == quick_read::Kind::Directory; }
    bool isText() const { return data && data->kind == quick_read::Kind::Text; }
    void resetPosition() {
        first = residual = 0;
        fontSize = 16;
        draggingThumb = false;
    }
    int advance(unsigned c) const {
        if (IS_LOW_SURROGATE(c)) return 0;
        return c >= 32 && c <= 126 ? ascii[c] : layoutFont;
    }
    void wrap(HDC dc, int width, int em) {
        if (width == layoutWidth && em == layoutFont) return;
        const Row anchor = first < int(rows.size()) ? rows[first] : Row{};
        layoutWidth = width;
        layoutFont = em;
        rows.clear();
        // Measure the actual face at this DPI. CJK fallback characters use
        // a full em. Keep UTF-16 surrogate pairs together at a line break.
        if (!GetCharWidth32W(dc, 32, 126, ascii + 32))
            std::fill_n(ascii + 32, 95, (em + 1) / 2);
        for (int line = 0; line < int(data->lines.size()); ++line) {
            const auto& s = data->lines[line];
            int begin = 0, used = 0;
            for (int i = 0; i < int(s.size()); ++i) {
                unsigned c = s[i];
                int step = advance(c);
                if (i > begin && used + step > width) {
                    rows.push_back({line, begin, i - begin});
                    begin = i;
                    used = 0;
                }
                used += step;
                if (IS_HIGH_SURROGATE(c) && i + 1 < int(s.size()) && IS_LOW_SURROGATE(s[i+1])) ++i;
            }
            rows.push_back({line, begin, int(s.size()) - begin});
        }
        first = 0;
        while (first + 1 < int(rows.size())) {
            auto next = rows[first+1];
            if (next.line > anchor.line || (next.line == anchor.line && next.offset > anchor.offset)) break;
            ++first;
        }
    }
    bool scroll(int index) {
        int value = std::clamp(index, 0, limit);
        if (value == first) return false;
        first = value;
        return true;
    }
    bool wheel(int delta, bool control) {
        residual += delta;
        int steps = residual / WHEEL_DELTA;
        residual %= WHEEL_DELTA;
        if (!steps) return false;
        if (control && isText()) {
            int value = std::clamp(fontSize + steps * 2, 12, 32);
            if (value == fontSize) return false;
            fontSize = value;
            return true;
        }
        return scroll(first - steps * 3);
    }
    void down(POINT point) {
        draggingThumb = limit && PtInRect(&track, point);
        start = point.y;
        origin = first;
        if (draggingThumb && !PtInRect(&thumb, point))
            start = (thumb.top + thumb.bottom) / 2;
    }
    bool move(POINT point) {
        int dy = point.y - start;
        int travel = track.bottom - track.top - (thumb.bottom - thumb.top);
        if (draggingThumb && travel > 0) return scroll(origin + MulDiv(dy, limit, travel));
        return scroll(origin - dy / lineHeight);
    }
    wstring status() const {
        if (isText()) {
            wstring value = data->encoding;
            if (!value.empty()) value += L"    ";
            value += quick_read::sizeLabel(data->bytes);
            if (!rows.empty()) value += L"    第 " + std::to_wstring(rows[first].line + 1) +
                L" 行    滚轮浏览    Ctrl + 滚轮调字号";
            return value;
        }
        wstring value = isFolder() ? L"文件夹    当前层" : L"压缩包    只读目录";
        value += L"    " + std::to_wstring(data->items.size()) + L" 项";
        if (limit) value += L"    滚轮或拖动浏览";
        return value;
    }
    void draw(HDC dc, RECT area, const Theme& theme, int dpi) {
        auto px = [dpi](int n) { return MulDiv(n, dpi, 96); };
        const bool txt = isText();
        const int right = area.right - px(25);
        const int label = area.left + px(22);
        const int number = area.left + px(62);
        const int body = number + px(18);
        const int sizeLeft = right - px(105);
        const bool showType = right - label > px(460);
        const int typeLeft = sizeLeft - (showType ? px(118) : 0);
        const int endName = typeLeft - px(16);
        const int top = area.top;
        int y = top + px(10);
        if (data->lines.empty() && data->items.empty()) {
            text(dc, area, data->note, theme.muted, DT_CENTER);
            return;
        }
        if (!txt) {
            y = top + px(36);
            text(dc, {label,top,endName,y}, isFolder() ? L"名称" : L"包内路径", theme.muted);
            if (showType) text(dc, {typeLeft,top,sizeLeft,y}, L"类型", theme.muted);
            text(dc, {sizeLeft,top,right,y}, isFolder() ? L"大小" : L"原始大小", theme.muted, DT_RIGHT);
            fill(dc, {area.left,y-1,area.right,y}, theme.border);
            y += px(4);
        }
        int bottom = area.bottom - px(6);
        if (!data->note.empty()) {
            bottom -= px(28);
            text(dc, {label,bottom,right,area.bottom}, data->note, theme.accent);
        }
        HFONT font{};
        HGDIOBJ old{};
        if (txt) {
            font = CreateFontW(-px(fontSize),0,0,0,FW_NORMAL,FALSE,FALSE,FALSE,DEFAULT_CHARSET,0,0,
                               CLEARTYPE_QUALITY,DEFAULT_PITCH,L"Microsoft YaHei UI");
            if (font) old = SelectObject(dc, font);
            wrap(dc, std::max(px(64), right - body - px(3)), px(fontSize));
        }
        lineHeight = std::max(1, px(txt ? fontSize + 10 : 30));
        int count = int(txt ? rows.size() : data->items.size());
        visible = std::max(1, (bottom - y) / lineHeight);
        limit = std::max(0, count - visible);
        first = std::clamp(first, 0, limit);
        track = {right+px(7), y, area.right-1, bottom};
        if (txt) fill(dc, {number+px(8),y,number+px(8)+1,bottom}, theme.border);
        std::vector<int> spacing;
        for (int i = first; i < std::min(count, first + visible); ++i, y += lineHeight) {
            int end = y + lineHeight;
            if (txt) {
                const auto row = rows[i];
                if (!row.offset)
                    text(dc, {area.left,y,number,end}, std::to_wstring(row.line+1), theme.muted, DT_RIGHT);
                if (row.length) {
                    // Use the layout's exact advances. Font fallback must not cause
                    // DrawText to silently replace the end of a wrapped line with “…”.
                    const auto* value = data->lines[row.line].data() + row.offset;
                    spacing.resize(row.length);
                    for (int j = 0; j < row.length; ++j) spacing[j] = advance(value[j]);
                    SetTextColor(dc, theme.ink);
                    RECT clip{body, y, right, end};
                    ExtTextOutW(dc, body, y + px(3), ETO_CLIPPED, &clip, value, row.length, spacing.data());
                }
            } else {
                const auto& item = data->items[i];
                if (i % 2) fill(dc, {area.left,y,track.left,end}, theme.bar);
                text(dc, {label,y,endName,end}, item.name, item.folder ? theme.accent : theme.ink);
                if (showType) {
                    auto dot = item.name.find_last_of(L"./\\");
                    bool ext = dot != wstring::npos && item.name[dot] == L'.' &&
                        dot + 1 < item.name.size() && item.name.size() - dot <= 12;
                    wstring type = item.folder ? L"文件夹" : ext ? item.name.substr(dot+1) : L"文件";
                    text(dc, {typeLeft,y,sizeLeft,end}, type, theme.muted);
                }
                text(dc, {sizeLeft,y,right,end}, quick_read::sizeLabel(item.size), theme.muted, DT_RIGHT);
            }
        }
        if (font) { SelectObject(dc, old); DeleteObject(font); }
        if (limit) {
            int height = track.bottom - track.top;
            int length = std::min(height, std::max(px(24), MulDiv(height, visible, count)));
            int pos = track.top + MulDiv(height - length, first, limit);
            thumb = {track.left, pos, track.right, pos + length};
            fill(dc, {track.left+px(5),pos,track.right-px(5),pos+length}, theme.muted);
        }
    }
};
