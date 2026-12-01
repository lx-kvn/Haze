//! 介面：內容延伸到視窗頂端的自繪標題區 + 假的霧化底圖 + 測試背景視窗。
//!
//! 動畫原則（apple-design）：
//! - 按下（pointer-down）就有回饋，放開才觸發；按下後拖出按鈕範圍，高亮就消失，放開不觸發。
//! - 用 ease-out 曲線近似「臨界阻尼彈簧」（不彈跳），按下 90 ms、放開 220 ms。
//! - Slint 的屬性動畫從「目前畫面上的值」重新出發，所以中途改變目標可以直接打斷。
//! - 軟體繪圖（software renderer）不支援 transform-scale，所以「按下縮小」是直接縮放底板與圖示的寬高、保持置中。

slint::slint! {
    import { Palette } from "std-widgets.slint";

    // 一顆右上角按鈕：圓角小方塊底板 + 線條圖示（Path）。
    component ChromeButton {
        in property <bool> dark;
        in property <bool> danger;
        in property <bool> window-active: true;
        // Snap Layouts 模式下，最大化按鈕的滑鼠事件走非客戶區，由 Rust 把狀態塞進來。
        in property <bool> ext-hover;
        in property <bool> ext-pressed;
        in property <length> size: 30px;
        in property <string> icon;
        callback clicked();

        out property <bool> hovered: ta.has-hover || root.ext-hover;
        // 按下後拖出去：視覺上取消高亮（放開也不會觸發 clicked）。
        out property <bool> down: (ta.pressed && ta.has-hover) || root.ext-pressed;

        property <color> hover-bg: root.danger ? (root.dark ? #FF453A : #FF3B30) : (root.dark ? #ffffff1f : #0000000f);
        // 閒置色 = 滑過色的透明版，避免從透明黑漸變到紅色時中間發灰。
        property <color> idle-bg: root.hover-bg.with-alpha(0);
        property <color> down-bg: root.danger ? (root.dark ? #D9382F : #D42F26) : (root.dark ? #ffffff38 : #00000024);
        property <color> fg: (root.danger && (root.hovered || root.down)) ? #ffffff : (root.dark ? #F5F5F7 : #1D1D1F);

        property <float> s: root.down ? 0.93 : 1.0;
        animate s { duration: root.down ? 90ms : 220ms; easing: cubic-bezier(0.22, 1, 0.36, 1); }

        width: root.size;
        height: root.size;

        Rectangle {
            width: root.size * root.s;
            height: root.size * root.s;
            x: (root.width - self.width) / 2;
            y: (root.height - self.height) / 2;
            border-radius: 8px * root.s;
            background: root.down ? root.down-bg : (root.hovered ? root.hover-bg : root.idle-bg);
            animate background { duration: root.down ? 60ms : 160ms; easing: cubic-bezier(0.22, 1, 0.36, 1); }
        }

        Path {
            width: 10px * root.s;
            height: 10px * root.s;
            x: (root.width - self.width) / 2;
            y: (root.height - self.height) / 2;
            viewbox-width: 10;
            viewbox-height: 10;
            commands: root.icon;
            fill: transparent;
            stroke: root.fg;
            stroke-width: 1.1px;
            opacity: (root.window-active || root.hovered) ? 0.9 : 0.4;
            animate stroke { duration: 160ms; easing: cubic-bezier(0.22, 1, 0.36, 1); }
            animate opacity { duration: 200ms; easing: ease-out; }
        }

        ta := TouchArea {
            clicked => { root.clicked(); }
        }
    }

    export component MainWindow inherits Window {
        title: "記事本 — Haze 實驗 04";
        preferred-width: 900px;
        preferred-height: 600px;
        min-width: 480px;
        min-height: 320px;

        // 標題列幾何：由 Rust 傳進來，跟 WM_NCHITTEST 用同一組常數。
        in property <length> title-h: 44px;
        in property <length> btn-size: 30px;
        in property <length> btn-gap: 6px;
        in property <length> pad-r: 8px;

        in property <bool> is-maximized;
        in property <bool> window-active: true;
        in property <bool> nc-max-hover;
        in property <bool> nc-max-pressed;
        in property <string> status;
        in property <string> mode-text;

        out property <bool> dark: Palette.color-scheme == ColorScheme.dark;

        callback minimize-clicked();
        callback maximize-clicked();
        callback close-clicked();
        callback scheme-changed(bool);

        changed dark => { root.scheme-changed(self.dark); }

        // 0 = 跟系統、1 = 強制淺色、2 = 強制深色
        public function apply-scheme(s: int) {
            if (s == 1) {
                Palette.color-scheme = ColorScheme.light;
            } else if (s == 2) {
                Palette.color-scheme = ColorScheme.dark;
            }
        }

        property <color> fg: root.dark ? #F5F5F7 : #1D1D1F;
        property <color> fg2: root.dark ? #EBEBF5 : #3C3C43;
        property <color> blob1: root.dark ? #3E63C8 : #A0C6FF;
        property <color> blob2: root.dark ? #8A3D6E : #FFC1D9;
        property <color> blob3: root.dark ? #2F7A63 : #B6F0D3;

        background: root.dark ? #1C1C1E : #F2F2F7;

        // 最小化再叫回來時，Windows 會丟掉視窗畫面，但 Slint 只會重畫有變動的區塊（winit 在 Windows 上
        // 不會通知「被遮住」）。Rust 在還原時切換這個值，讓一個蓋滿全視窗的透明方塊變動，逼整個畫面重畫一次。
        in property <bool> repaint-tick;
        Rectangle {
            background: root.repaint-tick ? #00000001 : #00000000;
        }

        // ── 假的霧化底圖：柔和漸層 + 幾團色塊 + 模糊的「文字列」 ──
        Rectangle {
            background: root.dark
                ? @linear-gradient(160deg, #1D2333 0%, #2A2131 100%)
                : @linear-gradient(160deg, #DFE9F7 0%, #F6E9F0 100%);
        }
        Rectangle {
            x: parent.width * -0.05;
            y: parent.height * 0.05;
            width: parent.width * 0.65;
            height: self.width;
            background: @radial-gradient(circle, root.blob1.with-alpha(0.55) 0%, root.blob1.with-alpha(0) 70%);
        }
        Rectangle {
            x: parent.width * 0.45;
            y: parent.height * -0.2;
            width: parent.width * 0.6;
            height: self.width;
            background: @radial-gradient(circle, root.blob2.with-alpha(0.55) 0%, root.blob2.with-alpha(0) 70%);
        }
        Rectangle {
            x: parent.width * 0.35;
            y: parent.height * 0.45;
            width: parent.width * 0.55;
            height: self.width;
            background: @radial-gradient(circle, root.blob3.with-alpha(0.45) 0%, root.blob3.with-alpha(0) 70%);
        }
        for w[i] in [0.62, 0.48, 0.71, 0.55, 0.66, 0.38, 0.59, 0.7, 0.44, 0.63, 0.52, 0.68, 0.4, 0.57, 0.61, 0.5] : Rectangle {
            x: 56px;
            y: root.title-h + 40px + i * 30px;
            width: (root.width - 112px) * w;
            height: 11px;
            border-radius: 5.5px;
            background: root.dark ? #ffffff0d : #0000000b;
        }

        // ── 中間的小卡片 ──
        Rectangle {
            width: min(460px, root.width - 48px);
            height: 210px;
            x: (root.width - self.width) / 2;
            y: root.title-h + (root.height - root.title-h - self.height) / 2;
            border-radius: 16px;
            background: root.dark ? #2C2C2ECC : #FFFFFFB8;
            border-width: 1phx;
            border-color: root.dark ? #ffffff1a : #ffffffee;

            VerticalLayout {
                padding: 24px;
                spacing: 8px;
                alignment: center;
                Text {
                    text: "自繪外框";
                    font-size: 28px;
                    font-weight: 700;
                    letter-spacing: -0.6px;
                    color: root.fg;
                    horizontal-alignment: center;
                }
                Text {
                    text: "拖標題列的空白處移動，拖到螢幕邊緣會貼齊，雙擊最大化。四邊四角都能縮放。";
                    wrap: word-wrap;
                    font-size: 13px;
                    color: root.fg2;
                    opacity: 0.85;
                    horizontal-alignment: center;
                }
                Text {
                    text: root.status;
                    font-size: 12px;
                    letter-spacing: 0.2px;
                    color: root.fg2;
                    opacity: 0.6;
                    horizontal-alignment: center;
                }
                Text {
                    text: root.mode-text;
                    font-size: 11px;
                    letter-spacing: 0.2px;
                    color: root.fg2;
                    opacity: 0.45;
                    horizontal-alignment: center;
                }
            }
        }

        // ── 標題列：沒有獨立的橫條，底下的內容一路延伸到視窗頂端，只在上面放圖示、標題和按鈕 ──
        Rectangle {
            x: 0;
            y: 0;
            width: root.width;
            height: root.title-h;

            // 小鎖頭：鎖環（描邊）+ 鎖身（填色），都用 Path 畫
            Rectangle {
                x: 16px;
                y: (parent.height - 15px) / 2;
                width: 12px;
                height: 15px;
                opacity: root.window-active ? 0.9 : 0.4;
                animate opacity { duration: 200ms; easing: ease-out; }
                Path {
                    x: 0;
                    y: 0;
                    width: 12px;
                    height: 8px;
                    viewbox-width: 12;
                    viewbox-height: 8;
                    commands: "M 3.4 8 L 3.4 4.1 A 2.6 2.6 0 0 1 8.6 4.1 L 8.6 8";
                    fill: transparent;
                    stroke: root.fg;
                    stroke-width: 1.4px;
                }
                Path {
                    x: 0;
                    y: 6.5px;
                    width: 12px;
                    height: 8.5px;
                    viewbox-width: 12;
                    viewbox-height: 8.5;
                    commands: "M 2.2 0 L 9.8 0 Q 12 0 12 2.2 L 12 6.3 Q 12 8.5 9.8 8.5 L 2.2 8.5 Q 0 8.5 0 6.3 L 0 2.2 Q 0 0 2.2 0 Z";
                    fill: root.fg;
                    stroke: transparent;
                }
            }

            Text {
                x: 36px;
                y: (parent.height - self.height) / 2;
                text: "記事本";
                font-size: 13px;
                font-weight: 600;
                letter-spacing: 0.1px;
                color: root.fg;
                opacity: root.window-active ? 0.9 : 0.45;
                animate opacity { duration: 200ms; easing: ease-out; }
            }

            // 右上角三顆按鈕（位置跟 Rust 的 hit test 用同一組數字算）
            ChromeButton {
                x: root.width - root.pad-r - 3 * root.btn-size - 2 * root.btn-gap;
                y: (root.title-h - root.btn-size) / 2;
                size: root.btn-size;
                dark: root.dark;
                window-active: root.window-active;
                icon: "M 1 5.5 L 9 5.5";
                clicked => { root.minimize-clicked(); }
            }
            ChromeButton {
                x: root.width - root.pad-r - 2 * root.btn-size - root.btn-gap;
                y: (root.title-h - root.btn-size) / 2;
                size: root.btn-size;
                dark: root.dark;
                window-active: root.window-active;
                ext-hover: root.nc-max-hover;
                ext-pressed: root.nc-max-pressed;
                icon: root.is-maximized
                    // 還原：前面一個方塊 + 後面露出的一角
                    ? "M 2.6 3 L 6.4 3 Q 7.5 3 7.5 4.1 L 7.5 7.9 Q 7.5 9 6.4 9 L 2.6 9 Q 1.5 9 1.5 7.9 L 1.5 4.1 Q 1.5 3 2.6 3 Z M 3.5 1 L 7.4 1 Q 9 1 9 2.6 L 9 6.5"
                    // 最大化：圓角方塊
                    : "M 2.8 1.5 L 7.2 1.5 Q 8.5 1.5 8.5 2.8 L 8.5 7.2 Q 8.5 8.5 7.2 8.5 L 2.8 8.5 Q 1.5 8.5 1.5 7.2 L 1.5 2.8 Q 1.5 1.5 2.8 1.5 Z";
                clicked => { root.maximize-clicked(); }
            }
            ChromeButton {
                x: root.width - root.pad-r - root.btn-size;
                y: (root.title-h - root.btn-size) / 2;
                size: root.btn-size;
                dark: root.dark;
                danger: true;
                window-active: root.window-active;
                icon: "M 1.8 1.8 L 8.2 8.2 M 8.2 1.8 L 1.8 8.2";
                clicked => { root.close-clicked(); }
            }
        }
    }

    // 量測用的背景視窗：純程式產生的灰階漸層，讓截圖裡的陰影拍在這上面，而不是使用者桌面。
    export component Backdrop inherits Window {
        title: "Haze 實驗 04 測試背景";
        no-frame: true;
        preferred-width: 800px;
        preferred-height: 600px;
        in property <bool> dark;

        background: root.dark
            ? @linear-gradient(180deg, #3A3A3C 0%, #2C2C2E 100%)
            : @linear-gradient(180deg, #ECECF0 0%, #DADAE0 100%);

        Text {
            x: 24px;
            y: root.height - self.height - 20px;
            text: "Haze 實驗 04 測試背景";
            font-size: 12px;
            color: root.dark ? #ffffff40 : #00000040;
        }
    }
}
