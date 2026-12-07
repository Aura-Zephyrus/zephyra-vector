// 本文件由 stack.rs 的 #[cfg(test)] mod tests 抽出 —— 测试代码与生产代码分离。
// 模块路径不变（src 里的声明用 #[path] 指过来），所以 use super::* 与私有可见性都照旧。

use super::*;
use crate::text::{TextDecoration, TextEngine, TextRender};

fn stack(advance: f32) -> TextStack<FixedWidth> {
    TextStack::new(FixedWidth { advance })
}

/// 同一行的字形必须**共用一条基线**：无 descender 的字，位图底落在基线上。
///
/// 这条钉的是本次实测的第二个 bug：`dst.y` 公式把 offset 的符号搞反
/// （offset 是 y-down、基线之上为负），于是每个字形的**顶部**贴到基线上 ——
/// 'h' 与 'e' 顶相同、底差一个字高，descender 整个消失。
/// `FixedWidth` 的 offset 恒 0，测不出这条；所以用 `VaryingOffset`。
/// 与 `FixedWidth` 同形，但如实报告"这是 CJK 字形"，用于钉住小字补墨只对 CJK 生效。
#[derive(Debug, Default, Clone)]
struct CjkFixedWidth(FixedWidth);

impl GlyphSource for CjkFixedWidth {
    fn glyph_id(&mut self, ch: char) -> u32 {
        self.0.glyph_id(ch)
    }
    fn advance(&mut self, glyph_id: u32, px_size: f32) -> f32 {
        self.0.advance(glyph_id, px_size)
    }
    fn rasterize(&mut self, glyph_id: u32, px_size: u32) -> Option<AtlasRaster> {
        self.0.rasterize(glyph_id, px_size)
    }
    fn font_id(&self) -> u32 {
        self.0.font_id()
    }
    fn is_cjk(&self, _font_id: u32, _glyph_id: u32) -> bool {
        true
    }
}

fn embolden_for<S: GlyphSource>(source: S, text: &str, size: f32) -> f32 {
    use crate::paint::GlyphMask;
    let mut s = TextStack::new(source);
    let st = TextStyle {
        size,
        ..Default::default()
    };
    let shaped = s.shape(text, &st, None);
    let (_t, quads) = s.glyph_quads(&shaped, Point::ZERO, &st).unwrap();
    let GlyphMask::Msdf { embolden, .. } = quads[0].mask else {
        panic!("默认应为灰度 MSDF");
    };
    embolden
}

#[test]
fn small_text_stem_darkening_applies_to_all_scripts() {
    // 小字（≤24px）笔画只有一两个屏幕像素宽：不补墨就整块发虚。这与字重无关
    // —— DirectWrite / Skia 的 stem darkening 同样不分字重，所以拉丁小字也吃
    // 同一档（2026-12-05 真机：card-desc 14px Regular 实心像素 7% -> 70%）。
    // 安全性由 text_aa_band_px 收窄 AA 带保证：≤16px 时 aa=0.15 个值域单位，
    // 0.5 - 0.15 - 0.25 = 0.10 > 0，smoothstep 下界不会转负。
    assert_eq!(
        embolden_for(FixedWidth { advance: 10.0 }, "A", 11.0f32),
        stem_darken_units(11.0),
        "size=11.0f32 latin small text also gets embolden"
    );
    assert_eq!(
        embolden_for(CjkFixedWidth::default(), "字", 11.0f32),
        stem_darken_units(11.0),
        "size=11.0f32 CJK gets embolden"
    );
    assert_eq!(
        embolden_for(FixedWidth { advance: 10.0 }, "A", 13.0),
        stem_darken_units(13.0),
        "size=13.0 latin small text also gets embolden"
    );
    assert_eq!(
        embolden_for(CjkFixedWidth::default(), "字", 13.0),
        stem_darken_units(13.0),
        "size=13.0 CJK gets embolden"
    );
    assert_eq!(
        embolden_for(FixedWidth { advance: 10.0 }, "A", 16.0),
        stem_darken_units(16.0),
        "size=16.0 latin small text also gets embolden"
    );
    assert_eq!(
        embolden_for(CjkFixedWidth::default(), "字", 16.0),
        stem_darken_units(16.0),
        "size=16.0 CJK gets embolden"
    );
    assert_eq!(
        embolden_for(FixedWidth { advance: 10.0 }, "A", 20.0),
        stem_darken_units(20.0),
        "size=20.0 latin small text also gets embolden"
    );
    assert_eq!(
        embolden_for(CjkFixedWidth::default(), "字", 20.0),
        stem_darken_units(20.0),
        "size=20.0 CJK gets embolden"
    );
    assert_eq!(
        embolden_for(FixedWidth { advance: 10.0 }, "A", 24.0),
        stem_darken_units(24.0),
        "size=24.0 latin small text also gets embolden"
    );
    assert_eq!(
        embolden_for(CjkFixedWidth::default(), "字", 24.0),
        stem_darken_units(24.0),
        "size=24.0 CJK gets embolden"
    );
}

#[test]
fn bold_atlas_key_separates_bold_from_regular_for_all_scripts() {
    let tier = 128;
    let bold = bold_atlas_px(tier, true);
    let regular = bold_atlas_px(tier, false);
    assert_ne!(bold, regular, "加粗与 Regular 必须用不同图集键");
    assert_ne!(bold & BOLD_AMOUNT_MASK, 0, "加粗位图要带合成档位");
    assert_eq!(regular, tier, "Regular 不带合成 flags");
    assert_eq!(
        bold & !ATLAS_FLAG_MASK,
        tier,
        "掩掉标志位后必须回到栅格基准档"
    );
}

#[test]
fn glyphs_on_one_line_share_a_baseline() {
    let mut s = TextStack::new(VaryingOffset {
        advance: 10.0,
        full: 20.0,
        width: 8.0,
    });
    let style = TextStyle {
        size: 20.0,
        ..Default::default()
    };
    let shaped = s.shape("ahep", &style, None);
    let origin = Point::new(0.0, 0.0);
    let (_atlas, quads) = s.glyph_quads(&shaped, origin, &style).unwrap();
    assert_eq!(quads.len(), 4, "a h e p 各一个四边形");

    let bottom = |q: &GlyphQuad| q.dst.y + q.dst.height;
    // a / h / e 都无 descender：底必须相等（= 基线）。
    let bottoms = [bottom(&quads[0]), bottom(&quads[1]), bottom(&quads[2])];
    for b in bottoms {
        assert!(
            (b - bottoms[0]).abs() < 0.001,
            "同一行无 descender 的字必须共基线：{:?}",
            bottoms
        );
    }
    // p 有 descender：底必须**低于**基线（比基线大）。
    assert!(
        bottom(&quads[3]) > bottoms[0] + 1.0,
        "p 的 descender 必须伸到基线之下：{} vs 基线 {}",
        bottom(&quads[3]),
        bottoms[0]
    );
    // 升部字（h）的顶必须**高于** x-height 字（a）的顶。
    assert!(
        quads[1].dst.y < quads[0].dst.y - 1.0,
        "h 的顶应高于 a 的顶：{} vs {}",
        quads[1].dst.y,
        quads[0].dst.y
    );
}

#[test]
fn empty_text_yields_no_lines() {
    let mut s = stack(10.0);
    let shaped = s.shape("", &TextStyle::default(), None);
    assert!(shaped.lines.is_empty(), "空文本应是零行");
    assert_eq!(
        shaped.size,
        Size::new(0.0, 0.0),
        "空文本的尺寸必须是 0 —— 否则空标签会凭空占一个行高"
    );
    assert!(
        s.glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default())
            .is_none(),
        "空文本不应产出绘制命令"
    );
}

#[test]
fn newline_splits_lines() {
    let mut s = stack(10.0);
    let shaped = s.shape("a\nb\nc", &TextStyle::default(), None);
    assert_eq!(shaped.lines.len(), 3, "显式换行应产生三行");
    assert!(
        !shaped.lines[..2].iter().any(|l| l.is_last),
        "只有最后一行该标 is_last"
    );
    assert!(shaped.lines[2].is_last, "最后一行必须标 is_last");
}

#[test]
fn max_width_forces_wrapping() {
    let mut s = stack(10.0);
    let style = TextStyle::default();
    let unwrapped = s.shape("aaaaaaaaaa", &style, None).lines.len();
    let wrapped = s.shape("aaaaaaaaaa", &style, Some(35.0)).lines.len();
    assert!(
        wrapped > unwrapped,
        "限宽应产生更多行：{wrapped} vs {unwrapped}"
    );
    // 每行不得超出上限。
    for line in &s.shape("aaaaaaaaaa", &style, Some(35.0)).lines {
        assert!(line.width <= 35.0 + 1e-3, "行宽 {} 超出 35", line.width);
    }
}

#[test]
fn a_single_glyph_wider_than_max_width_still_gets_its_own_line() {
    // 断行前会先判断 `!current.is_empty()`，所以一个超宽的单字形不会导致
    // 无限切分或空行。
    let mut s = stack(100.0);
    let shaped = s.shape("ab", &TextStyle::default(), Some(10.0));
    assert_eq!(shaped.lines.len(), 2, "每个字形各占一行");
}

#[test]
fn measured_width_grows_with_text() {
    let mut s = stack(10.0);
    let style = TextStyle::default();
    let short = s.shape("ab", &style, None).size.width;
    let long = s.shape("abcdefgh", &style, None).size.width;
    assert!(long > short, "更多字符应更宽：{short} vs {long}");
}

#[test]
fn line_height_multiplies_the_font_size() {
    let mut s = stack(10.0);
    let base = TextStyle {
        size: 10.0,
        ..Default::default()
    };
    let h_default = s.shape("X", &base, None).size.height;
    assert!(
        (h_default - 12.0).abs() < 1e-3,
        "默认行高 1.2 × 10 = 12，实得 {h_default}"
    );

    let loose = TextStyle {
        size: 10.0,
        line_height: Some(2.0),
        ..Default::default()
    };
    let h_loose = s.shape("X", &loose, None).size.height;
    assert!(
        (h_loose - 20.0).abs() < 1e-3,
        "行高 2.0 × 10 = 20，实得 {h_loose}"
    );
}

#[test]
fn baselines_advance_by_one_line_height_each() {
    let mut s = stack(10.0);
    let shaped = s.shape("a\nb\nc", &TextStyle::default(), None);
    let lh = 1.2 * 14.0;
    for (i, line) in shaped.lines.iter().enumerate() {
        assert!(
            (line.baseline.y - (i as f32 + 1.0) * lh).abs() < 1e-3,
            "第 {i} 行基线应为 {}，实得 {}",
            (i as f32 + 1.0) * lh,
            line.baseline.y
        );
    }
}

/// 图集装不下一次排版的所有字形时（会淘汰 + 重排），产出的 uv **互不重叠**。
///
/// # 这条在钉什么
///
/// 淘汰会重排整张图集，所有幸存的 uv 都变。若 `glyph_quads` 边放边读（第一趟里
/// 每放一个就立刻记下 uv），先记下的 uv 会在中途中改变含义 —— 它指向的位置会被
/// 后来者占用。画面上是「几个字换成了别的字」，而且随淘汰时机随机变化。
///
/// 两趟写法（先全放、再统一读）之后，同一个图集位置不会出现在两个四边形上。
/// **重叠就是边放边读留下的指纹** —— 这是从外面唯一能观测到这件事的地方。
///
/// 用小图集（32×32，只装得下 9 个）而不是默认的 1K²：后者要上万个字形才满，
/// 那样的测试既慢又容易因为排版细节变化而失效。
///
/// ⚠ 这条测试曾经**从未运行过** —— `#[test]` 被缩进掉到了函数体外（缩进比模块
/// 体深），于是它只是个没人调用的私有函数，编译器只给一条 `dead_code` 警告。
///
/// 它恰好是本文件里**最关键**的那条：第一趟"边放边读"是这里最容易写错的结构，
/// 而这条测试是唯一能抓住它的断言。它没运行这件事本身很说明问题 ——
/// **缩进错误的测试不会失败，它只是消失**，所以要靠 `dead_code` 警告发现。
#[test]
fn eviction_produces_non_overlapping_uvs() {
    // 替身在基准分辨率画 32×32 的墨 + 两圈 SDF 留白 = 48×48。
    // 160×160 只装得下 3×3 = 9 个，而下面排 12 个字符 ⇒ 必然淘汰。
    let mut s = TextStack::with_atlas_size(FixedWidth { advance: 10.0 }, 160);
    let style = TextStyle {
        size: 16.0,
        ..Default::default()
    };
    let shaped = s.shape("ABCDEFGHIJKL", &style, None);
    let (_, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("有字形来源时不该返回 None");

    assert!(
        s.atlas_stats().evictions > 0,
        "12 个字形装进只放得下 9 个的图集，应当发生过淘汰 —— 否则这条测试没测到东西"
    );
    assert!(!quads.is_empty(), "淘汰之后仍应有字形可见");

    for i in 0..quads.len() {
        for j in i + 1..quads.len() {
            let (a, b) = (quads[i].uv, quads[j].uv);
            let disjoint =
                a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y;
            assert!(
                disjoint,
                "四边形 {i} 与 {j} 的 uv 重叠（{:?} / {:?}）—— \
                     这就是「边放边读」的指纹：先记下的 uv 被后来的重排改成了别处",
                a, b
            );
        }
    }

    // uv 现在覆盖含 SDF 留白的整块；留白处的值是 0，所以要查**中心**的墨。
    // 重排若把墨放错地方，这条会挂。
    let size = s.atlas().size() as usize;
    let pixels = s.atlas().pixels();
    for (k, q) in quads.iter().enumerate() {
        let x = (q.uv.x * size as f32 + q.uv.width * size as f32 * 0.5) as usize;
        let y = (q.uv.y * size as f32 + q.uv.height * size as f32 * 0.5) as usize;
        assert!(x < size && y < size, "四边形 {k} 的 uv 越出图集");
        assert!(
            pixels[(y * size + x) * 4] > 0,
            "四边形 {k} 的 uv 中心指向的 SDF 是空的"
        );
    }
}

/// 回归：`stack.rs:765` 的 debug_assert 崩溃不是"断言写太严"，而是 shelf 打包器
/// 真把字形放到了画布外。用**混合高度**的字形 + 小图集反复触发淘汰/重排，
/// 每次都检查所有 quad 的 uv 仍在 [0,1]、且指向本帧图集里的非空像素
/// （= 像素与 uv 同版，没有旧布局残留）。
#[test]
fn mixed_height_eviction_never_emits_out_of_bounds_or_stale_uvs() {
    struct MixedHeight;
    impl GlyphSource for MixedHeight {
        fn glyph_id(&mut self, ch: char) -> u32 {
            ch as u32
        }
        fn advance(&mut self, _glyph_id: u32, _px_size: f32) -> f32 {
            10.0
        }
        fn rasterize(&mut self, glyph_id: u32, _px_size: u32) -> Option<AtlasRaster> {
            // 高度交替：正是旧 place() 只在横向放不下时换行会越界的那一类输入。
            let w = 8u32;
            let h = 6 + (glyph_id % 5) * 7;
            let ink = vec![255u8; (w * h) as usize];
            Some(AtlasRaster {
                offset: Point::ZERO,
                width: w,
                height: h,
                sdf: from_coverage(&ink, w, h, SDF_PADDING),
                spread: SDF_SPREAD,
                base_px: 64.0,
                is_bitmap: false,
            })
        }
        fn font_id(&self) -> u32 {
            0
        }
    }

    let mut s = TextStack::with_atlas_size(MixedHeight, 128);
    let style = TextStyle {
        size: 14.0,
        ..Default::default()
    };
    let mut saw_repack = false;
    let mut last_rev = s.atlas_revision();
    for batch in 0..6u32 {
        let text: String = (0..40u32)
            .map(|i| char::from_u32('一' as u32 + batch * 40 + i).unwrap())
            .collect();
        let shaped = s.shape(&text, &style, None);
        let (_texture, quads) = s
            .glyph_quads(&shaped, Point::ZERO, &style)
            .expect("有字形来源时不该返回 None");
        assert!(!quads.is_empty(), "批次 {batch} 应有可见字形");

        let side = s.atlas().size() as usize;
        let pixels = s.atlas().pixels();
        for (k, q) in quads.iter().enumerate() {
            assert!(
                q.uv.x >= 0.0 && q.uv.y >= 0.0,
                "批次 {batch} 字形 {k} uv 为负: {:?}",
                q.uv
            );
            assert!(
                q.uv.x + q.uv.width <= 1.0 + 1e-4 && q.uv.y + q.uv.height <= 1.0 + 1e-4,
                "批次 {batch} 字形 {k} uv 越出图集边界（旧实现在此崩溃）: {:?}",
                q.uv
            );
            // uv 中心必须落在本帧图集的非空像素上：若缓存的是旧版 uv，
            // 重排后这里会指到空格或邻字的留白。
            let px = ((q.uv.x + q.uv.width * 0.5) * side as f32) as usize;
            let py = ((q.uv.y + q.uv.height * 0.5) * side as f32) as usize;
            assert!(px < side && py < side, "批次 {batch} 字形 {k} uv 采样越界");
            assert!(
                pixels[(py * side + px) * 4] > 0,
                "批次 {batch} 字形 {k} 的 uv 指向空像素（与图集像素版本不一致）"
            );
        }
        if s.atlas_revision() != last_rev {
            saw_repack = true;
            last_rev = s.atlas_revision();
        }
    }
    assert!(
        saw_repack,
        "本测试必须真的触发过图集重排，否则没测到淘汰路径"
    );
}

#[test]
fn glyph_quads_have_normalized_uvs() {
    let mut s = stack(10.0);
    let shaped = s.shape("Hello", &TextStyle::default(), None);
    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default())
        .unwrap();
    assert_eq!(quads.len(), 5, "5 个字符应有 5 个四边形");
    for q in &quads {
        assert!(
            q.uv.x >= 0.0
                && q.uv.y >= 0.0
                && q.uv.x + q.uv.width <= 1.0
                && q.uv.y + q.uv.height <= 1.0,
            "uv 必须归一化到 (0,1)：{:?}",
            q.uv
        );
        assert!(q.dst.width > 0.0 && q.dst.height > 0.0);
    }
}

#[test]
fn glyph_quads_follow_the_origin() {
    let mut s = stack(10.0);
    let shaped = s.shape("A", &TextStyle::default(), None);
    let (_, at_zero) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default())
        .unwrap();
    let (_, moved) = s
        .glyph_quads(&shaped, Point::new(100.0, 50.0), &TextStyle::default())
        .unwrap();
    let dx = moved[0].dst.x - at_zero[0].dst.x;
    let dy = moved[0].dst.y - at_zero[0].dst.y;
    assert!(
        (dx - 100.0).abs() < 1e-3,
        "横向偏移应等于 origin.x，实得 {dx}"
    );
    assert!(
        (dy - 50.0).abs() < 1e-3,
        "纵向偏移应等于 origin.y，实得 {dy}"
    );
}

#[test]
fn the_same_text_packs_each_glyph_only_once() {
    let mut s = stack(10.0);
    let shaped = s.shape("aaa", &TextStyle::default(), None);
    let _ = s.glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default());
    let after_first = s.atlas_stats().glyphs;
    // 再渲染一次同样的文本 —— 图集不得增长。
    let _ = s.glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default());
    assert_eq!(
        s.atlas_stats().glyphs,
        after_first,
        "重复文本不得重复打包（否则图集会被同一批字形撑满）"
    );
}

#[test]
fn disabled_stack_produces_nothing() {
    let mut s = TextStack::disabled(FixedWidth { advance: 10.0 });
    let shaped = s.shape("Hello", &TextStyle::default(), None);
    assert_eq!(shaped.size, Size::new(0.0, 0.0), "无字体模式应测出零尺寸");
    assert_eq!(s.advance('a', &TextStyle::default()), 0.0);
    assert_eq!(s.line_height(&TextStyle::default()), 0.0);
    assert!(s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &TextStyle::default())
        .is_none());
}

/// 字号必须**原样**从排版传到绘制，不许反推。
///
/// # 这条测试替换掉的是什么
///
/// 原本是 `infer_px_size_recovers_a_plausible_value`：它喂一段手工搭的 `ShapedText`
/// （步进按 0.5em 设），断言能反推出接近的字号。那条断言**只对纯拉丁成立**。
///
/// CJK 是全角，步进 ≈ 1em，于是反推公式的 `最大步进 / 0.5` 给出**两倍**字号：
/// 16px 的中文被按 32px 栅格化，而布局步进仍是 16px —— 字形互相叠压。
///
/// demo 的文本几乎全是中文，所以这条路径一直在产出错误结果。症状是「字挤成一团」，
/// 而它与「字体不含 CJK」「GPU 没画出来」在截图上极像。
///
/// 现在字号由 `shape` 直接写进 [`ShapedText::px_size`]，所以断言是「等于」而不是
/// 「接近」—— 而**含 CJK 时也必须成立**。
#[test]
fn font_size_is_forwarded_not_inferred() {
    for px in [12.0f32, 16.0, 18.0, 24.0, 32.0] {
        let mut s = TextStack::new(FixedWidth { advance: 1.0 });
        let style = TextStyle {
            size: px,
            ..Default::default()
        };
        // 全角步进（CJK）：1em。这正是让旧公式错两倍的那一档。
        let shaped = s.shape("中文", &style, None);
        assert_eq!(shaped.px_size, px, "字号 {px} 必须在 ShapedText 里原样保留");
        let (_tex, quads) = s
            .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
            .expect("有字体时应有字形四边形");
        assert!(!quads.is_empty());
        // FixedWidth 替身固定画 32px 见方的墨（不随 SDF 档位变）；四边形覆盖
        // 墨 + 两圈 SDF 留白，再按 显示字号 / 替身基准字号 (64) 缩放。
        let ink = 32.0f32;
        let base = 64.0f32;
        let expect = (ink + 2.0 * crate::text::SDF_PADDING as f32) * px / base;
        assert_eq!(
            quads[0].dst.height, expect,
            "字号 {px} 时四边形高度应为 {expect} —— 若与字号无关，说明缩放没生效"
        );
    }
}

/// 空排版的字号是 0，而 `glyph_quads` 对空 `lines` 直接返回 `None` ——
/// 所以「0 号字号」不会被拿去查图集。
#[test]
fn empty_layout_makes_no_quads_so_zero_font_size_is_harmless() {
    let mut s = stack(7.0);
    let empty = ShapedText::default();
    assert_eq!(empty.px_size, 0.0, "默认构造的排版结果字号为 0");
    assert!(
        s.glyph_quads(&empty, Point::new(0.0, 0.0), &TextStyle::default())
            .is_none(),
        "没有行就没有字形可画 —— 必须在查图集**之前**返回"
    );
}

#[test]
fn advance_matches_the_sum_of_glyph_advances() {
    let mut s = stack(7.0);
    let style = TextStyle::default();
    let text = "abc";
    let summed: f32 = text.chars().map(|c| s.advance(c, &style)).sum();
    let shaped_width = s.shape(text, &style, None).size.width;
    assert!(
        (summed - shaped_width).abs() < 1e-2,
        "advance 之和应等于整段宽度：{summed} vs {shaped_width}"
    );
}

/// 一个"按 id 奇偶决定去留"的策略：奇数留、偶数丢。
///
/// 刻意选一个**与 LRU 无关**的判据 —— 这样测试才能区分"策略真的被采纳"与
/// "碰巧与默认策略结果一致"。
struct OddOnly;

impl super::super::EvictionPolicy for OddOnly {
    fn evict(
        &self,
        entries: &[super::super::EntryInfo],
        _need: (u32, u32),
        _side: u32,
    ) -> Option<super::super::EvictPlan> {
        Some(super::super::EvictPlan {
            survivors: entries
                .iter()
                .filter(|e| e.key.glyph_id % 2 == 1)
                .map(|e| e.key)
                .collect(),
            dropped: entries
                .iter()
                .filter(|e| e.key.glyph_id % 2 == 0 && e.padded.0 > 0)
                .count(),
        })
    }
}

/// 宿主侧换策略必须真的生效 —— 否则 [`EvictionPolicy`] 只是个够不着的契约。
///
/// 宿主实际持有的是 `TextStack`，所以只有经 [`TextStack::set_atlas_policy`] 这条
/// 路换上的策略才算数。这条测试用 12 个字形（'A'..'L'）打进只装得下 9 个的图集，
/// 触发淘汰后检查"偶数字形真的没了"。
#[test]
fn host_can_install_custom_eviction_policy() {
    let mut s = TextStack::with_atlas_size(FixedWidth { advance: 10.0 }, 160);
    s.set_atlas_policy(OddOnly);
    let style = TextStyle {
        size: 16.0,
        ..Default::default()
    };
    let shaped = s.shape("ABCDEFGHIJKL", &style, None);
    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .expect("有字形来源时不该返回 None");

    assert!(
        s.atlas_stats().evictions > 0,
        "12 个字形装进只放得下 9 个的图集，应当发生过淘汰 —— 否则这条测试没测到东西"
    );

    // 'A'..'L' 的码点连续，所以 id 偶数 = B,D,F,H,J,L。
    //
    // ⚠ 判据是「偶数字形**确实少了**」，不是「偶数字形一个都不在」。
    //
    // 后者会误判：淘汰只在**放不下**时才发生，而 12 个字形是逐个插入的 ——
    // 最后几个（尤其 'L'）可能是在最后一次淘汰**之后**才落进图集的，那时策略
    // 根本还没被问到。它们留在图集里完全正常，不是策略失效。
    //
    // 真正能区分"策略生效"与"碰巧与 LRU 一致"的判据是：奇数字形**全部**保留，
    // 而偶数字形至少少了一个（默认 LRU 会丢最旧的，恰好也是偶数，但也会
    // 在字形更多时丢奇数 —— 所以"奇数全留"才是策略的指纹）。
    let all: Vec<u32> = ('A'..='L').map(|c| c as u32).collect();
    // 16px 走小字号 stem darkening => 键是 tier|BOLD_FLAG，与裸 SDF_BASE_PX 不是同一份位图。
    let key = bold_atlas_px(crate::text::SDF_BASE_PX, true);
    let present: Vec<u32> = all
        .iter()
        .copied()
        .filter(|id| s.atlas().get(0, *id, key).is_some())
        .collect();

    let evens: Vec<u32> = all.iter().copied().filter(|id| id % 2 == 0).collect();
    let odds: Vec<u32> = all.iter().copied().filter(|id| id % 2 == 1).collect();

    for id in &odds {
        assert!(
            s.atlas().get(0, *id, key).is_some(),
            "id={id} 是奇数，OddOnly 策略要求保留 —— 若它被丢了，说明策略没生效"
        );
    }
    let evens_left: Vec<u32> = evens
        .iter()
        .copied()
        .filter(|id| s.atlas().get(0, *id, key).is_some())
        .collect();
    assert!(
        evens_left.len() < evens.len(),
        "6 个偶数字形应当至少丢掉一个（策略要求全丢），实得仍剩 {:?}",
        evens_left
    );
    assert!(
        present.len() <= 9,
        "160×160 只装得下 9 个 48×48 的字形，实得 {} —— 复验或打包有问题",
        present.len()
    );
    assert!(!quads.is_empty(), "淘汰之后仍应有字形可见");
}

/// 装饰线作为额外的纯色 RECT 四边形产出，位置由基线决定。
#[test]
fn decorations_are_emitted_as_rect_quads() {
    let mut s = stack(10.0);
    let style = TextStyle {
        size: 20.0,
        decoration: TextDecoration {
            underline: true,
            strikethrough: true,
            overline: true,
        },
        decoration_thickness: Some(1.0),
        decoration_offset: Some(4.0),
        ..Default::default()
    };
    let shaped = s.shape("AB", &style, None);
    let glyph_count = shaped.lines[0].glyphs.len();
    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    assert_eq!(
        quads.len(),
        glyph_count + 3,
        "两个字形 + 三条装饰线应为 5 个四边形，实得 {}",
        quads.len()
    );
    let deco: Vec<_> = quads
        .iter()
        .filter(|q| (q.kind - crate::render::quad::kind::RECT).abs() < 0.01)
        .collect();
    assert_eq!(deco.len(), 3);
    let baseline_y = shaped.lines[0].baseline.y;
    // overline 在基线之上（y 更小），underline 在基线之下。
    let ys: Vec<f32> = deco.iter().map(|q| q.dst.y).collect();
    // 产出顺序：underline、strikethrough、overline。
    assert!(
        (ys[0] - (baseline_y + 4.0 - 0.5)).abs() < 0.01,
        "underline 应在基线下 4px（减去半线宽），实得 {}",
        ys[0]
    );
    assert!(
        ys[2] < baseline_y - 15.0,
        "overline 应在字形顶部附近，实得 {}",
        ys[2]
    );
    for q in &deco {
        assert!((q.dst.height - 1.0).abs() < 0.01, "装饰线粗细应为 1px");
    }
}

/// Justify 只在非末行的空白处分配额外间距。
#[test]
fn justify_spreads_only_non_final_lines() {
    let mut s = stack(10.0);
    let style = TextStyle {
        size: 20.0,
        text_align: crate::text::TextAlign::Justify,
        ..Default::default()
    };
    // 第一段 "a b" 宽 30px，容器 40px；它是非末行，应拉伸到 40px。
    // 第二段 "c" 是末行，保持左对齐。
    let shaped = s.shape("a b\nc", &style, Some(40.0));
    assert_eq!(shaped.lines.len(), 2);
    let first = &shaped.lines[0];
    assert!(!first.is_last);
    assert!(
        (first.width - 40.0).abs() < 0.01,
        "非末行应拉伸到容器宽度，实得 {}",
        first.width
    );
    // 空格后的字形应被推后 10px。
    assert!(
        (first.glyphs[2].offset.x - 30.0).abs() < 0.01,
        "空格后的字形应右移 10px，实得 {}",
        first.glyphs[2].offset.x
    );
    let last = &shaped.lines[1];
    assert!(last.is_last);
    assert!((last.glyphs[0].offset.x).abs() < 0.01, "末行不应拉伸");
}

/// `TextStyle.embolden` 覆盖回退链合成值，一路传到顶点掩码。
#[test]
fn embolden_override_reaches_vertex_mask() {
    let mut s = stack(10.0);
    let style = TextStyle {
        size: 20.0,
        embolden: Some(0.021),
        ..Default::default()
    };
    let shaped = s.shape("A", &style, None);
    let (_atlas, quads) = s
        .glyph_quads(&shaped, Point::new(0.0, 0.0), &style)
        .unwrap();
    assert!(
        (quads[0].mask.embolden() - 0.021).abs() < 1e-6,
        "伪粗体阈值应传到 mask，实得 {}",
        quads[0].mask.embolden()
    );
}

/// Small CJK must not stack the SDF threshold offset on top of a wide AA band.
///
/// At <=16px `w` is ~0.43..0.46; adding 0.25 makes the shader's
/// smoothstep lower bound negative, so even `sd=0` pixels get coverage and
/// the whole line turns into a gray mush (real gallery screenshot, 2026-12).
/// The 17..24px tier keeps the original compensation.
#[test]
fn stem_darkening_is_measured_in_display_pixels() {
    // 2026-12-05 回归：`GlyphMask::embolden` 是**归一化 SDF 单位**，
    // 1 单位 = `2 * SDF_SPREAD` 个图集像素（见 sdf.rs 的编解码）。
    // 曾经把 `SMALL_TEXT_EMBOLDEN = 0.35` 当常数直接发下去，而它在 24px 档
    // 等于每侧 0.95 个显示像素 —— CJK 2px 笔画涨到 4px 并焊死，整行实心块。
    //
    // 这条测试钉住两件事：
    //   1. embolden 换算回"显示像素"后必须等于 `SMALL_TEXT_EMBOLDEN`；
    //   2. `0.5 - w - emb` 必须明显大于 0，否则字形**外侧**也拿覆盖率。
    let base = TextStyle::default();
    for px in [11.0f32, 13.0, 16.0, 20.0, 24.0] {
        let emb = super::effective_embolden(&base, 0.0, px, true);
        let raster_scale = sdf_tier(px) as f32 / px;
        let shift_px = emb * 2.0 * SDF_SPREAD / raster_scale;
        assert!(
            (shift_px - SMALL_TEXT_EMBOLDEN).abs() < 0.02,
            "px={px}: emb={emb} 换算回显示像素是 {shift_px}，应等于 {}",
            SMALL_TEXT_EMBOLDEN
        );
        assert!(
            emb < 0.25,
            "px={px}: emb={emb} 会让 smoothstep 下界 0.5 - w - emb 逼近 0"
        );
    }
}

#[test]
fn sdf_embolden_applies_to_every_small_size() {
    // ≤24px 一律补墨（不分字重、不分字族）：AA 带由 `text_aa_band_px` 按字号收窄，
    // ≤16px 时 aa=0.15 个值域单位，`0.5 - 0.15 - 0.25 = 0.10 > 0`，smoothstep 下界
    // 不会再被推成负数（旧代码在 13px 用 0.5 的固定 aa，才会糊成灰块）。
    let base = TextStyle::default();
    for px in [11.0f32, 13.0, 16.0, 20.0, 24.0] {
        assert_eq!(
            super::effective_embolden(&base, 0.0, px, true),
            super::stem_darken_units(px),
            "px={px} 应补墨"
        );
        assert_eq!(
            super::effective_embolden(&base, 0.0, px, false),
            super::stem_darken_units(px),
            "px={px} 拉丁小字也应补墨"
        );
    }
    assert_eq!(
        super::effective_embolden(&base, 0.0, 40.0, true),
        0.0,
        "大字号笔画天然够粗"
    );
}
