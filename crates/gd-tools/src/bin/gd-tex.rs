//! Texture / font / shader / localisation tools.
#![no_std]
#![no_main]
#![cfg_attr(
    test,
    feature(custom_test_frameworks),
    test_runner(anvil_platform::test::runner),
    reexport_test_harness_main = "test_main"
)]

use anvil_platform::format;
use anvil_platform::slice::SliceExt;
use anvil_platform::string::StrExt;
use anvil_platform::string::{String, ToString};
use anvil_platform::vec::Vec;
use anvil_platform::{fs, println};

use anvil_platform::bail;
use anvil_platform::collections::SortedMap;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::{Hex, Right};
use gd_formats::jpeg::{self, Format, Sampling};
use gd_formats::{fnt::Font, ssh, tex::Tex, text::TagTable};
use gd_tools::cli::Args;
use gd_tools::load_input;
use gd_tools::show::Dbg;

const HELP: &str = "\
Grim Dawn .tex/.fnt/.ssh/tags tools

Usage: gd-tex <command> ...

Inputs are either a plain file or `ARCHIVE.arc::entry/name`.

Commands:
  scan <input>... [--verbose]      Parse every .tex/.fnt/.ssh/tags*.txt in the given .arc files or directories
  tex-info <input>                 Print a texture's header
  jpg <input> <out.jpg> [--frame N] [--mip N]
                                   Convert a texture (frame/mip, default 0/0) to JPEG: the colour, plus
                                   <out>.alpha.jpg (grayscale) unless opaque. A bitmap-font atlas becomes
                                   its alpha as grayscale in <out.jpg>
  fnt-info <input>                 Print a font's styles and the first glyphs
  ssh-dump <input> [--profile P]   Dump an .ssh profile: params, values, techniques with decoded states, DXBC
                                   reflection (profile default DirectX11)
  ssh-extract <input> <out> [--profile P]
                                   Write each shader blob of an .ssh profile to <out>/<value>_<vs|ps>.dxbc
  text <input> [tag]               Look up a tag in tags*.txt files (dir or Text_XX.arc)
";

/// Visit every (name, bytes) in .arc files / directories.
fn each_file(inputs: &[String], f: impl FnMut(&str, &[u8])) -> Result<()> {
    let wanted = |n: &str| {
        let l = n.to_ascii_lowercase();
        l.ends_with(".tex")
            || l.ends_with(".fnt")
            || l.ends_with(".ssh")
            || (l.ends_with(".txt") && TagTable::is_tag_file(&l))
    };
    gd_tools::each_input(inputs, wanted, f)
}

fn add(c: &mut SortedMap<String, usize>, k: impl Into<String>, n: usize) {
    *c.entry(k.into()).or_default() += n;
}

fn scan(inputs: &[String], verbose: bool) -> Result<()> {
    let mut counts: SortedMap<String, usize> = SortedMap::new();
    let mut errors = Vec::new();
    each_file(inputs, |name, data| {
        let l = name.to_ascii_lowercase();
        let res: Result<()> = (|| {
            if l.ends_with(".tex") {
                let t = Tex::parse(data)?;
                add(&mut counts, "tex: files", 1);
                if t.frames.len() > 1 {
                    add(&mut counts, "tex: animated (multi-frame)", 1);
                }
                for d in &t.frames {
                    add(
                        &mut counts,
                        format!("tex frame: ", d.format.format_name()),
                        1,
                    );
                    add(
                        &mut counts,
                        format!(
                            "tex frame: magic ",
                            if d.reversed { "DDSR" } else { "DDS " }
                        ),
                        1,
                    );
                    if d.faces == 6 {
                        add(&mut counts, "tex frame: cubemap", 1)
                    }
                    if d.generate_mips {
                        add(&mut counts, "tex frame: mipcount 0 (GenerateMips)", 1)
                    }
                    if d.truncated {
                        add(&mut counts, "tex frame: truncated mip chain", 1)
                    }
                    if d.mip_levels == 1 {
                        add(&mut counts, "tex frame: single mip", 1)
                    }
                    if !d.width.is_power_of_two() || !d.height.is_power_of_two() {
                        add(&mut counts, "tex frame: non-pow2", 1)
                    }
                }
            } else if l.ends_with(".fnt") {
                match Font::parse(data.to_vec())? {
                    Font::Bitmap(b) => {
                        add(
                            &mut counts,
                            format!("fnt: FNTX atlas ", Dbg(&b.atlas_format)),
                            1,
                        );
                        *counts.entry("fnt: FNTX styles (sum)".into()).or_default() +=
                            b.styles.len();
                    }
                    Font::Dynamic(d) => {
                        add(
                            &mut counts,
                            format!(
                                "fnt: FNTD embedded ",
                                match &d.font_file.get(..4) {
                                    Some(b"OTTO") => "OpenType/CFF",
                                    Some([0, 1, 0, 0]) => "TrueType",
                                    Some(b"ttcf") => "TT collection",
                                    _ => "other",
                                }
                            ),
                            1,
                        );
                    }
                }
            } else if l.ends_with(".ssh") {
                let s = ssh::Ssh::parse(data)?;
                add(&mut counts, "ssh: files", 1);
                for p in &s.profiles {
                    add(&mut counts, format!("ssh profile: ", p.name), 1);
                }
                if let Some(p) = s.profile("DirectX11") {
                    for v in &p.values {
                        if let ssh::Value::VertexShader(o) | ssh::Value::PixelShader(o) = v {
                            if o.is_dxbc() {
                                ssh::Dxbc::parse(&o.bytecode)?;
                                add(&mut counts, "ssh dx11: shader blobs (DXBC reflected ok)", 1);
                            } else {
                                add(
                                    &mut counts,
                                    "ssh dx11: D3D9 bytecode left in DirectX11 profile",
                                    1,
                                );
                            }
                        }
                    }
                } else {
                    add(&mut counts, "ssh: no DirectX11 profile", 1);
                }
            } else {
                let mut t = TagTable::default();
                t.add_file(data);
                add(&mut counts, "text: tag files", 1);
                *counts.entry("text: tags".into()).or_default() += t.len();
                *counts
                    .entry("text: duplicate keys (ignored)".into())
                    .or_default() += t.duplicates;
                *counts.entry("text: lines without '='".into()).or_default() += t.malformed;
            }
            Ok(())
        })();
        if let Err(e) = res {
            errors.push(format!(name, ": ", e));
        } else if verbose {
            println!("ok ", name);
        }
    })?;
    for (k, v) in &counts {
        println!(Right(v, 8), "  ", k);
    }
    println!(Right(errors.len(), 8), "  ERRORS");
    for e in errors.iter().take(50) {
        println!("  ", e);
    }
    Ok(())
}

/// What a JPEG export keeps of an RGBA image.
#[derive(Clone, Copy)]
enum Keep {
    /// Only the alpha, as grayscale: bitmap-font atlases, whose colour channels are shading.
    Alpha,
    /// The colour with this chroma sampling, and, unless the image is opaque, the alpha as grayscale beside it
    /// (`<stem>.alpha.jpg`).
    Colour(Sampling),
}

fn write_jpg(path: &str, w: u32, h: u32, rgba: &[u8], keep: Keep) -> Result<()> {
    let Keep::Colour(sampling) = keep else {
        fs::write(
            path,
            &jpeg::encode(w, h, Format::Alpha, Sampling::Full, rgba),
        )?;
        return Ok(());
    };
    fs::write(path, &jpeg::encode(w, h, Format::Rgba, sampling, rgba))?;
    if rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
        let alpha = anvil_platform::path::with_extension(path, "alpha.jpg");
        fs::write(
            &alpha,
            &jpeg::encode(w, h, Format::Alpha, Sampling::Full, rgba),
        )?;
        println!("wrote ", alpha);
    }
    Ok(())
}

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let mut args = Args::from_env(HELP);
    match args.command()?.as_str() {
        "scan" => {
            let verbose = args.flag("--verbose");
            let inputs = args.strings();
            args.finish()?;
            scan(&inputs, verbose)?
        }
        "tex-info" => {
            let input = args.arg("input")?;
            args.finish()?;
            let (_, b) = load_input(&input)?;
            let t = Tex::parse(&b)?;
            println!(
                "version ",
                t.version,
                " fps ",
                t.fps,
                " frames ",
                t.frames.len()
            );
            for (i, d) in t.frames.iter().enumerate() {
                println!(
                    "frame ",
                    i,
                    ": ",
                    d.width,
                    "x",
                    d.height,
                    " ",
                    d.format.format_name(),
                    " mips ",
                    d.mip_levels,
                    " faces ",
                    d.faces,
                    " reversed ",
                    d.reversed,
                    " genmips ",
                    d.generate_mips,
                    " truncated ",
                    d.truncated,
                    " bytes ",
                    d.data.len()
                );
            }
        }
        "jpg" => {
            let frame: usize = args.opt("--frame")?.unwrap_or(0);
            let mip: u32 = args.opt("--mip")?.unwrap_or(0);
            let (input, out) = (args.arg("input")?, args.arg("out")?);
            args.finish()?;
            let (name, b) = load_input(&input)?;
            if name.to_ascii_lowercase().ends_with(".fnt") {
                let Font::Bitmap(f) = Font::parse(b)? else {
                    bail!("dynamic (TTF) font has no atlas")
                };
                write_jpg(
                    &out,
                    f.atlas_width,
                    f.atlas_height,
                    &f.atlas_rgba8()?,
                    Keep::Alpha,
                )?;
            } else {
                let t = Tex::parse(&b)?;
                let d = t.frames.get(frame).context("no such frame")?;
                // Decode first: it rejects a mip the frame lacks before `level_dims` shifts by it.
                let rgba = d.decode_rgba8(mip)?;
                let (w, h) = d.level_dims(mip);
                // Normal maps keep full-resolution chroma: it carries their direction.
                let sampling = if name.to_ascii_lowercase().contains("_nml") {
                    Sampling::Full
                } else {
                    Sampling::Half
                };
                write_jpg(&out, w, h, &rgba, Keep::Colour(sampling))?;
            }
            println!("wrote ", out);
        }
        "fnt-info" => {
            let input = args.arg("input")?;
            args.finish()?;
            let (_, b) = load_input(&input)?;
            match Font::parse(b)? {
                Font::Dynamic(d) => println!(
                    "FNTD header ",
                    Dbg(&d.header),
                    ", embedded font ",
                    d.font_file.len(),
                    " bytes"
                ),
                Font::Bitmap(f) => {
                    println!(
                        "FNTX atlas ",
                        f.atlas_width,
                        "x",
                        f.atlas_height,
                        " ",
                        Dbg(&f.atlas_format),
                        " (",
                        f.atlas.len(),
                        " bytes), ",
                        f.styles.len(),
                        " styles"
                    );
                    for s in &f.styles {
                        println!(
                            "  size ",
                            s.size,
                            " flags ",
                            s.flags,
                            " ascent ",
                            s.ascent,
                            " line ",
                            s.line_height,
                            " extra ",
                            s.extra,
                            " glyphs ",
                            s.glyphs.len(),
                            " kerning ",
                            s.kerning.len()
                        );
                    }
                    if let Some(s) = f.styles.first() {
                        for g in s.glyphs.iter().take(8) {
                            println!(
                                "    ",
                                Dbg(&char::from_u32(g.code as u32)),
                                " code ",
                                g.code,
                                " abc ",
                                Dbg(&[g.a, g.width, g.c]),
                                " h ",
                                g.height,
                                " y ",
                                g.y_offset,
                                " uv ",
                                Dbg(&g.uv0),
                                Dbg(&g.uv1),
                                " adv ",
                                g.advance()
                            );
                        }
                    }
                }
            }
        }
        "ssh-dump" => {
            let profile = args
                .opt_str("--profile")?
                .unwrap_or_else(|| "DirectX11".into());
            let input = args.arg("input")?;
            args.finish()?;
            let (_, b) = load_input(&input)?;
            let s = ssh::Ssh::parse(&b)?;
            println!(
                "profiles: ",
                Dbg(&s
                    .profiles
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>())
            );
            let p = s.profile(&profile).context("no such profile")?;
            println!("== params");
            for (i, pa) in p.params.iter().enumerate() {
                println!(
                    "  [",
                    i,
                    "] ",
                    pa.name,
                    " ",
                    Dbg(&pa.ty),
                    if pa.material { " (material)" } else { "" },
                    pa.default
                        .map(|d| format!(" default=v", d))
                        .unwrap_or_default()
                );
            }
            println!("== values");
            for (i, v) in p.values.iter().enumerate() {
                match v {
                    ssh::Value::VertexShader(o) | ssh::Value::PixelShader(o) => {
                        let kind = if matches!(v, ssh::Value::VertexShader(_)) {
                            "VS"
                        } else {
                            "PS"
                        };
                        let r = ssh::Dxbc::parse(&o.bytecode).ok();
                        println!(
                            "  v",
                            i,
                            " ",
                            kind,
                            " ",
                            o.bytecode.len(),
                            " bytes ",
                            r.as_ref()
                                .map(|r| r.target.as_str())
                                .unwrap_or("(not DXBC)")
                        );
                        for bd in &o.bindings {
                            let n = p
                                .params
                                .get(bd.param as usize)
                                .map(|p| p.name.as_str())
                                .unwrap_or("?");
                            println!(
                                "      const ",
                                n, ": cb", bd.slot, " +", bd.offset, " (", bd.size, " bytes)"
                            );
                        }
                        if let Some(r) = r {
                            for res in &r.resources {
                                println!(
                                    "      bind ",
                                    res.name, " kind ", res.kind, " slot ", res.bind_point
                                );
                            }
                            for i in &r.inputs {
                                println!(
                                    "      in  ",
                                    i.semantic,
                                    i.index,
                                    " -> v",
                                    i.register,
                                    " mask ",
                                    "0x",
                                    Hex(i.mask)
                                );
                            }
                        }
                    }
                    v => println!("  v", i, " ", Dbg(v)),
                }
            }
            println!("== techniques");
            for t in &p.techniques {
                println!("  ", t.name, " (sort ", t.sort_order, ")");
                for (pi, pass) in t.passes.iter().enumerate() {
                    println!("    pass ", pi);
                    for st in &pass.states {
                        println!("      ", describe(p, st));
                    }
                }
            }
        }
        "ssh-extract" => {
            let profile = args
                .opt_str("--profile")?
                .unwrap_or_else(|| "DirectX11".into());
            let (input, out) = (args.arg("input")?, args.arg("out")?);
            args.finish()?;
            let (_, b) = load_input(&input)?;
            let s = ssh::Ssh::parse(&b)?;
            let p = s.profile(&profile).context("no such profile")?;
            fs::create_dir_all(&out)?;
            for (i, v) in p.values.iter().enumerate() {
                match v {
                    ssh::Value::VertexShader(o) => fs::write(
                        &anvil_platform::path::join(&out, &format!(i, "_vs.dxbc")),
                        &o.bytecode,
                    )?,
                    ssh::Value::PixelShader(o) => fs::write(
                        &anvil_platform::path::join(&out, &format!(i, "_ps.dxbc")),
                        &o.bytecode,
                    )?,
                    _ => {}
                }
            }
        }
        "text" => {
            let input = args.arg("input")?;
            let tag = args.optional();
            args.finish()?;
            let mut t = TagTable::default();
            each_file(&[input], |name, data| {
                if name.to_ascii_lowercase().ends_with(".txt") {
                    t.add_file(data)
                }
            })?;
            println!(
                t.len(),
                " tags, ", t.duplicates, " duplicates, ", t.malformed, " malformed"
            );
            if let Some(tag) = tag {
                let v = t.get(&tag).unwrap_or("<missing>");
                println!(tag, " = ", v);
                println!("stripped: ", gd_formats::text::strip_markup(v));
            }
        }
        other => bail!("unknown command ", other, " (see --help)"),
    }
    Ok(())
}

fn describe(p: &ssh::Profile, s: &ssh::StateAssign) -> String {
    let pname = |i: u32| {
        p.params
            .get(i as usize)
            .map(|p| p.name.as_str())
            .unwrap_or("?")
    };
    let v = p.int_of(s);
    let e = |f: fn(i32) -> &'static str| v.map(f).unwrap_or("?").to_string();
    let (name, val) = match s.state {
        0 => (
            "Texture",
            format!(
                "t",
                s.index,
                " = ",
                if s.literal {
                    format!(Dbg(&p.state_value(s)))
                } else {
                    pname(s.value).into()
                }
            ),
        ),
        1 => ("VertexShader", pname(s.value).into()),
        2 => ("PixelShader", pname(s.value).into()),
        3 => ("SrcBlend", e(blend_factor)),
        4 => ("DstBlend", e(blend_factor)),
        5 => ("DepthFunc", e(compare_func)),
        6 => ("AlphaTestFunc(D3D9 only)", e(compare_func)),
        7 => ("AlphaRef(D3D9 only)", format!(Dbg(&v))),
        8 => ("ColorWrite", format!(v.unwrap_or(-1) != 0)),
        9 => ("DepthWrite", format!(v.unwrap_or(-1) != 0)),
        10 => ("AddressU", format!("s", s.index, " ", e(address_mode))),
        11 => ("AddressV", format!("s", s.index, " ", e(address_mode))),
        15 => ("MinFilter", format!("s", s.index, " ", e(filter))),
        16 => ("MagFilter", format!("s", s.index, " ", e(filter))),
        17 => ("MipFilter", format!("s", s.index, " ", e(filter))),
        18 => ("CullMode", e(cull_mode)),
        19 => ("AlphaWrite", format!(v.unwrap_or(-1) != 0)),
        20 => ("DepthBias", format!(Dbg(&p.state_value(s)))),
        21 => ("DepthSlopeBias", format!(Dbg(&p.state_value(s)))),
        22 => ("BlendFactor", format!(Dbg(&p.state_value(s)))),
        23 => ("BlendOp", e(blend_op)),
        24 => ("StencilFunc", e(compare_func)),
        25 => ("StencilRef", format!(Dbg(&p.state_value(s)))),
        26 => ("StencilMask", format!(Dbg(&p.state_value(s)))),
        27 => ("StencilPassOp", e(stencil_op)),
        28 => ("StencilFailOp", e(stencil_op)),
        29 => (
            "SamplerState6(ignored by D3D11)",
            format!("s", s.index, " ", Dbg(&v)),
        ),
        30 => ("AlphaToCoverage", format!(v.unwrap_or(-1) != 0)),
        _ => (
            "Unknown",
            format!("state ", s.state, " index ", s.index, " value ", s.value),
        ),
    };
    format!(name, ": ", val)
}

/// Engine `RenderBlendFactor` → name (Direct3D11.dll `ConvertRenderBlendFactor`).
fn blend_factor(v: i32) -> &'static str {
    match v {
        0 => "One",
        2 => "DstColor",
        3 => "SrcColor",
        5 => "DstAlpha",
        6 => "SrcAlpha",
        7 => "OneMinusDstAlpha",
        8 => "OneMinusSrcAlpha",
        9 => "OneMinusDstColor",
        10 => "OneMinusSrcColor",
        11 => "BlendFactor",
        12 => "OneMinusBlendFactor",
        _ => "Zero",
    }
}
/// Depth/stencil test function (`SetDepthTestFunction`). 7+ disables the test.
fn compare_func(v: i32) -> &'static str {
    match v {
        0 => "Never",
        1 => "Equal",
        2 => "Less",
        3 => "LessEqual",
        4 => "Greater",
        5 => "GreaterEqual",
        6 => "NotEqual",
        _ => "Always",
    }
}
/// `SetCullingMode` (D3D11 default winding: clockwise = front).
fn cull_mode(v: i32) -> &'static str {
    match v {
        1 => "Front",
        2 => "Back",
        _ => "None",
    }
}
/// Sampler address mode (`SetSamplerState`).
fn address_mode(v: i32) -> &'static str {
    match v {
        1 => "Clamp",
        2 => "Border",
        _ => "Wrap",
    }
}
/// Sampler filter: 4 = point, anything else linear.
fn filter(v: i32) -> &'static str {
    if v == 4 { "Point" } else { "Linear" }
}
fn blend_op(v: i32) -> &'static str {
    match v {
        1 => "Subtract",
        2 => "ReverseSubtract",
        3 => "Min",
        4 => "Max",
        _ => "Add",
    }
}
/// `SetStencilWriteMode`.
fn stencil_op(v: i32) -> &'static str {
    match v {
        1 => "Replace",
        2 => "IncrementWrap",
        3 => "DecrementWrap",
        4 => "Zero",
        5 => "Invert",
        6 => "IncrementClamp",
        7 => "DecrementClamp",
        _ => "Keep",
    }
}
