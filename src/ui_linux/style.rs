//! Dark GTK4 stylesheet matching VK Tiny's native Windows palette and rounded geometry.

pub const DARK_CSS: &str = r#"
window, dialog, popover > contents {
    background-color: #111214;
    color: #eaeff2;
    font-size: 13px;
}

.vk-panel {
    background-color: #111214;
}

.vk-header {
    background-color: #1b1e22;
    border: 1px solid #393f46;
    border-radius: 6px;
    padding: 2px 8px;
    color: #8f979e;
    font-size: 12px;
    font-weight: 600;
}

.vk-btn {
    background-color: #22262a;
    color: #eaeff2;
    border: 1px solid #393f46;
    border-radius: 8px;
    padding: 4px 10px;
    min-height: 24px;
    font-weight: 600;
    box-shadow: none;
    background-image: none;
}

.vk-btn:hover {
    background-color: #2e343b;
}

.vk-btn:active {
    background-color: #3b342e;
}

.vk-btn-accent {
    background-color: #a01ea0;
    border-color: #c840c8;
    color: #ffffff;
}

.vk-btn-accent:hover {
    background-color: #b72cb7;
}

.vk-btn-icon {
    padding: 2px 8px;
    min-width: 28px;
}

.vk-entry {
    background-color: #1e2124;
    color: #eaeff2;
    border: 1px solid #393f46;
    border-radius: 8px;
    padding: 2px 8px;
    min-height: 24px;
    caret-color: #eaeff2;
    box-shadow: none;
}

.vk-entry:focus-within {
    border-color: #c840c8;
}

.vk-entry-compact {
    min-height: 20px;
    padding: 0px 6px;
    font-size: 12px;
}

.vk-list {
    background-color: #111214;
    color: #eaeff2;
}

.vk-list > row {
    background-color: transparent;
    border-radius: 8px;
    padding: 1px 4px;
    margin: 0px;
}

.vk-list > row:hover {
    background-color: #1b1e22;
}

.vk-list > row:selected {
    background-color: #192a3d;
    color: #ffffff;
}

.vk-row-active {
    background-color: #3a193d;
    border: 1px solid #8c2f8f;
    border-radius: 8px;
}

.vk-row-title {
    color: #eaeff2;
    font-weight: 700;
    font-size: 13px;
}

.vk-row-title-active {
    color: #f08cff;
    font-weight: 700;
    font-size: 13px;
}

.vk-row-artist {
    color: #8f979e;
    font-size: 11px;
}

.vk-row-num {
    color: #8f979e;
    font-size: 12px;
}

.vk-row-time {
    color: #8f979e;
    font-size: 12px;
}

.vk-muted {
    color: #8f979e;
    font-size: 12px;
}

.vk-section-hdr {
    color: #8f979e;
    font-size: 11px;
    font-weight: 700;
    padding: 6px 6px 2px 6px;
}

.vk-mix-label {
    color: #7cc4ff;
}

.vk-player-bar {
    border-top: 1px solid #272c33;
    padding-top: 6px;
}

.vk-now-title {
    color: #eaeff2;
    font-weight: 700;
    font-size: 13px;
}

.vk-cover-box {
    background-color: #1b1e22;
    border: 1px solid #393f46;
    border-radius: 8px;
}

scale trough {
    background-color: #31363c;
    border-radius: 3px;
    min-height: 4px;
}

scale highlight {
    background-color: #c840c8;
    border-radius: 3px;
    min-height: 4px;
}

scale slider {
    background-color: #ffffff;
    border-radius: 999px;
    min-width: 10px;
    min-height: 10px;
    margin: -3px;
    box-shadow: none;
}

paned > separator {
    background-color: #272c33;
    min-width: 2px;
    min-height: 2px;
}

scrollbar slider {
    background-color: #464c54;
    border-radius: 999px;
    min-width: 5px;
    min-height: 24px;
}

scrollbar slider:hover {
    background-color: #6b737d;
}

.vk-menu-item {
    background-color: transparent;
    color: #eaeff2;
    border: none;
    border-radius: 6px;
    padding: 5px 10px;
    font-weight: 400;
    box-shadow: none;
    background-image: none;
}

.vk-menu-item:hover {
    background-color: #2b3037;
}

.vk-menu-sep {
    background-color: #2c3138;
    min-height: 1px;
    margin: 3px 6px;
}

.vk-qr-frame {
    background-color: #ffffff;
    border-radius: 10px;
    padding: 12px;
}
"#;
