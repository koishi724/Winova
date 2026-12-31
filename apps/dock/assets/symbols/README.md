# 菜单栏图标资源

`*.bin` 是**预乘 alpha 的 BGRA** 裸位图，64×64，供 `Gfx::symbol_brush`
（`apps/dock/src/gfx.rs`）直接上传到 D2D，不需要运行时解码。

- `_w`：白色，用于**深色**菜单栏
- `_b`：黑色，用于**浅色**菜单栏

## 来源（全部为宽松开源许可）

| 用途 | 图标 | 库 | 许可 | 线宽（原库默认） |
|---|---|---|---|---|
| 展开箭头 | `nav-arrow-up` | Iconoir | ISC | 1.5（1.5） |
| 语言 | `translate` | Phosphor | MIT | 4.0 描边叠加（fill 型，无粗体版） |
| 静音 | `sound-off` | Iconoir | ISC | 2.2（1.5，加粗） |
| 音量低/高 | `sound-low` / `sound-high` | Iconoir | ISC | 2.2（1.5，加粗） |
| 网络 | `wifi` | Iconoir | ISC | 2.2（1.5，加粗） |
| 离线 | `wifi-off` | Iconoir | ISC | 2.2（1.5，加粗） |
| 以太网 | `network` | Iconoir | ISC | 2.2（1.5，加粗） |
| 搜索 | `search` | Iconoir | ISC | 2.2（1.5，加粗） |
| 设置 | `adjustments-horizontal` | Tabler | MIT | 1.8（2，调细） |
| 打印（菜单行） | `printer` | Iconoir | ISC | 2.2（1.5，加粗） |

线宽在 `scripts/bake-symbols.py` 的 `ICONS` 表**第三项**里逐图标配置，改完重跑脚本即可
（注意各库 viewBox 不同：Iconoir/Tabler 是 24，Phosphor 是 256，数值不可直接换算）。
Phosphor 是纯 fill 图标，加粗靠在下面垫一层同色描边（`paint-order: stroke`）。

**第四项是视觉缩放系数**（1.0 = 仅按面积归一化）。等面积不等于等视觉大小：
笔画密的「文A」、圆润的放大镜看着偏大，稀疏的喇叭、扁平的箭头看着偏小。
当前系数：chevron 0.68、lang 1.02、mute 0.99、net 0.98、search 0.96、settings 0.98
（2026-11-21 晚按用户要求：语言调大一点、箭头调小较多）。
调完实测包围盒面积：常规图标约 2200–2491，箭头 1104（46×24）。
注意箭头长宽比扁平，`visual` 在 **0.82 以上会被 `MAX_SIDE` 上限吃掉**（改了不生效），
要继续缩小必须压到 0.82 以下。

## 重新生成

```bash
python scripts/bake-symbols.py
```

需要 Pillow 与 Google Chrome。脚本会下载 SVG、用无头 Chrome 按 64×64 透明底渲染
（白/黑两套）、转成预乘 BGRA 写回本目录。新增图标时改脚本里的 `ICONS` 表，
再在 `menubar.rs` 的 `mod symbol` 里加两条 `include_bytes!`。

### 视觉大小归一化

不同图标集在 64×64 画布里的内容占比差别很大，直接缩放到同一尺寸会让某些图标
明显偏大（曾出现语言图标比喇叭图标大一圈）。脚本在转 BGRA 前做**包围盒面积归一化**：
裁到实际墨迹，按面积缩放到 `TARGET_AREA`（默认 52×46），并用 `MAX_SIDE` 兜底防止溢出画布。
偏心图标（如扁平的展开箭头）因长宽比限制面积会略小，这是形状决定的，符合箭头类图标的惯例。

调大小改脚本顶部的 `TARGET_AREA` / `MAX_SIDE` 后重跑即可。

**不要**把这些图标换成 Segoe Fluent Icons 的字体字符：在部分环境下码点渲染成
歪扭线条（这也是换掉字体方案的原因）。文件菜单的「打印」就是最后一处字体字符，
2026-11-24 换成这里的 `printer`——字体字符比同一行的文字细一档，挨着看很显眼。

**所有符号都从 `apps/dock/src/symbols.rs` 取**，菜单栏、弹出菜单共用同一套常量。
新增图标只需：改脚本 → 重跑 → 在这个常量表里加两条 `include_bytes!`。
