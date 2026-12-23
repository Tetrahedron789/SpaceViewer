//! Groups file extensions into broad kinds and gives each kind and folder depth a colour.

use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Category {
    Video,
    Image,
    Audio,
    Document,
    Archive,
    /// Installers, disk images and virtual machine disks.
    DiskImage,
    Program,
    Code,
    Data,
    System,
    Other,
}

impl Category {
    pub const ALL: [Self; 11] = [
        Self::Video,
        Self::Image,
        Self::Audio,
        Self::Document,
        Self::Archive,
        Self::DiskImage,
        Self::Program,
        Self::Code,
        Self::Data,
        Self::System,
        Self::Other,
    ];

    /// Plural UI label, e.g. `Videos`, `Disk images`, `Programs`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Videos",
            Self::Image => "Images",
            Self::Audio => "Audio",
            Self::Document => "Documents",
            Self::Archive => "Archives",
            Self::DiskImage => "Disk images",
            Self::Program => "Programs",
            Self::Code => "Code",
            Self::Data => "Data",
            Self::System => "System",
            Self::Other => "Other",
        }
    }

    /// Classifies a lowercase extension without its dot.
    pub fn of_extension(extension: &str) -> Self {
        static SORTED: LazyLock<Vec<(&str, Category)>> = LazyLock::new(|| {
            let mut table: Vec<_> = extensions().collect();
            table.sort_unstable();
            table
        });
        SORTED
            .binary_search_by_key(&extension, |entry| entry.0)
            .map_or(Self::Other, |index| SORTED[index].1)
    }
}

fn extensions() -> impl Iterator<Item = (&'static str, Category)> {
    EXTENSIONS.iter().flat_map(|&(category, list)| {
        list.split_ascii_whitespace()
            .map(move |ext| (ext, category))
    })
}

/// Ambiguous extensions go to whatever fills more space on a typical Windows disk: `ts` is
/// TypeScript but `mts` is camera footage, `obj` is a compiler's output and not a 3D model.
const EXTENSIONS: &[(Category, &str)] = &[
    (
        Category::Video,
        "264 265 3g2 3gp 3gpp amv asf av1 avi bik bik2 bk2 braw camproj camrec divx dv dvr-ms evo \
         f4v flv gifv h264 h265 hevc insv ivf lrv m1v m2t m2ts m2v m4v mjpeg mjpg mkv mod mov mp4 \
         mpe mpeg mpg mpv mts mxf nsv ogm ogv qt r3d rm rmvb smk svi tod trec tscproj usm vob \
         webm wlmp wm wmv wtv xvid y4m yuv",
    ),
    (
        Category::Image,
        "3fr ai ani apng arw astc avif bmp bpg cdr cr2 cr3 crw cur dcm dcr dds dib djvu dng emf \
         eps erf exr fff fig fits gif hdr heic heics heif hif icns ico iiq indd jfif jp2 jpe jpeg \
         jpg jpx jxl jxr kdc kra ktx ktx2 lrcat lrdata lrprev mdc mef mos mrw nef nrw ora orf pam \
         pbm pcx pdn pef pgm pic png pnm ppm procreate psb psd psp pspimage ptx pvr qoi raf raw \
         rw2 rwl sketch sr2 srf srw svg svgz tga thm tif tiff vtf wbmp wdp webp wmf x3f xbm xcf \
         xd xpm",
    ),
    (
        Category::Audio,
        "8svx aa aac aax ac3 ac4 aif aifc aiff alac als amr ape au aup aup3 awb bank bnk caf cda \
         cpr cue dff dsf dts eac3 ec3 flac flp fsb gp5 gpx it kar logicx m3u m3u8 m4a m4b m4p m4r \
         mid midi mka mlp mp1 mp2 mp3 mpa mpc mptm nki nkx npr oga ogg oma opus pls ptf ra rpp \
         s3m sf2 sf3 sfz snd sng spx tak tta voc w64 wav wave wem wma wpl wv xm xwb xwm",
    ),
    (
        Category::Document,
        "abw azw azw3 azw4 bib cbr cbz chm csl diz doc docm docx dot dotm dotx dvi dwf dwfx dwg \
         dxf eml emlx enex epub fb2 fodt fountain gdoc gsheet gslides hwp hwpx ics idml ifc ipt \
         key lit log lyx markdown md mdx mht mhtml mobi mpp msg nfo numbers odf odg odp ods odt \
         one onepkg onetoc2 org otp ots ott oxps pages pdf pmd pot potm potx pps ppsm ppsx ppt \
         pptm pptx prc ps pub rfa rst rtf rvt scriv sldasm slddrw sldprt srt ssa step stp sub sxc \
         sxi sxw tex text txt vcf vsd vsdm vsdx vtt wbk wks wpd wps wri xla xlam xls xlsb xlsm \
         xlsx xlt xltm xltx xmind xps",
    ),
    (
        Category::Archive,
        "001 002 003 7z ace alz apkg ar arc arj asar b1 bak bkf br bup bz bz2 bzip2 cab cbt cpio \
         crate deb dz ear egg gem gho gz gzip ha jar kgb lha lz lz4 lzh lzma lzo mrimg nupkg old \
         pea pkg r00 r01 r02 r03 rar rev rpm rz s7z sbf sit sitx snupkg spf sqx sz tar taz tbz \
         tbz2 tgz tib tibx tlz txz tzst uue v2i vbk vib vsix war wbcat wbverify whl xar xip xpi \
         xz z z01 z02 z03 zip zipx zoo zpaq zst zstd",
    ),
    (
        Category::DiskImage,
        "aab adf apk apkm apks appinstaller appx appxbundle appxupload avdx avhd avhdx b5t b6t \
         bif bwt ccd cdi cso d64 daa dmg dsk esd ffu flatpak gcm gdi hdd img imz ipa isn iso isz \
         mds msi msix msixbundle msixupload msm msp msu nrg nsp nvram ova ovf partimg pbp qcow \
         qcow2 qed rvz simg snap swm toast uif vdi vfd vhd vhdpmem vhds vhdx vmdk vmem vmrs vmsn \
         vmss vsv wbfs wia wim wux xci xva",
    ),
    (
        Category::Program,
        "8bf a accdr acm action addin aex air api app ax bpl class com cpl crx ctp dex dll dylib \
         efi elf exe exp fon gadget gch ilk iobj ipdb jnilib ko la lib lo mex mexw64 msc msstyles \
         nexe node o oat obj ocx odex pch pdb pif plugin ps1xml pyc pyd pyo rlib rll rmeta run \
         sbr scr so tlb tlh tli vst vst3 vxd wasm winmd wll xbe xex xll xpl",
    ),
    (
        Category::Code,
        "ada adb ads agc ahk applescript as asm asp aspx astro au3 awk bas bash bat bicep bzl c \
         c++ cbl cc cg cjs clj cljs cls cmake cmd cob coffee comp cpp cppm cr cs cshtml csproj \
         css csx cts cu cuh cxx d dart dfm diff dockerfile dpr editorconfig ejs el elm erl ex exs \
         f f03 f90 f95 fbs feature filters fish for frag frm fs fsi fsproj fsx fx fxh gd gdshader \
         geom gitattributes gitignore glsl gml go gql gradle graphql groovy h h++ haml hbs hcl hh \
         hlsl hlsli hpp hrl hs hta htm html hxx i idl iml inc inl ino ipp ipynb iss ixx j2 java \
         jl js jsm jsp jsx kt kts kv less lhs lisp lsp lua m m4 mak make mako map mjs mk ml mli \
         mm nim nix njk nsi nut pas patch php php3 phtml pl plx pm po pod pp prisma pro props \
         proto ps1 psd1 psm1 pug purs pxd pxi py pyi pyw pyx qml r rake razor rb rc rc2 rego res \
         resx rexx rkt rmd rs s sass sbt scala scm scss sh shader sln slnx sol sql srcjar st styl \
         sv svelte svh swift targets tcl tf tfvars thrift toml tpl ts tsx twig v vala vb vba vbe \
         vbproj vbs vcproj vcxproj vert vhdl vue wat wgsl wsdl wsf wxi wxl wxs xaml xhtml xproj \
         xsd xsl xslt yaml yml zig zsh",
    ),
    (
        Category::Data,
        "3dm 3ds 3mf aas aasx abc accdb accde arrow arrows avro b3d ba2 bdb bff big bin bkhd \
         blend blend1 blob bsa bson bsp bz2data c4d cache cas cbor cdb cdx ckpt coreml csv ctb \
         ctl dae dat data db db-journal db-shm db-wal db3 dbc dbf dbx dem dta duckdb dump ecw edb \
         eot esl esm esp fbx fdb feather forge fpt frx gcode gdb geojson ggml gguf glb gltf gmz \
         gpkg gpt gresource h5 hdf hdf5 hip hprof ibd idx ipl itl joblib json json5 jsonc jsonl \
         kdb kdbx keras kml kmz las laz ldb ldf litertlm lmdb lock lua64 lwo ma mat max mb mbox \
         mbtiles mca mcpack mcworld mdb mdf mdl mdx5 mesh meta mlmodel mmdb mpk mpq msgpack myd \
         myi nbt nc ndf ndjson nif nii npk npy npz nsf obb onnx orc osm ost pack pack2 pak \
         parquet pb pbf pcap pcapng pck pdparams pickle pkb pkl plist ply pma pst pt pth ptl qvd \
         rda rdata rdb rds realm rec ress rom rpa rpf rpyc safetensors sas7bdat sav save sbsar \
         sc2map sc2replay sdf sga sgy shp shx skp slice smali sqlite sqlite-shm sqlite-wal \
         sqlite3 sst stl store tab tbl tfevents tflite tfrecord tiger toc topojson torrent trn \
         tsv uasset ubulk ucas uexp umap unity unity3d unitypackage upk usd usda usdc usdz utoc \
         uvtt vdf vmx vpk vrm w3x wad warc wld xml xmp xyz yy zarr",
    ),
    (
        Category::System,
        "adml admx adv aux bcd blf cat cdf-ms cdxml cer ci clb compositefont crmlog crt \
         deskthemepack diagcab diagpkg dit dmp drv dtd edb-shm etl evt evtx fnt hdmp hiv hlp icc \
         icl icm ime inf inf_loc ini inx jcp jfm jrs jtx lex library-ms lnk log1 log2 man \
         manifest mdmp mof mui mum ncf nls nt olb otf p7b p7s p7x pem pf pfb pfm pfx pnf pol ppd \
         ppkg ptxml reg regtrans-ms rsp sdb sdi search-ms sqm swp sys temp theme themepack tmp \
         ttc ttf url wer wid woff woff2 xrm-ms",
    ),
];

/// Straight-alpha sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    const INK: Self = Self::hex(0x111111);
    const WHITE: Self = Self::hex(0xFFFFFF);

    const fn hex(value: u32) -> Self {
        Self((value >> 16) as u8, (value >> 8) as u8, value as u8)
    }

    /// Linear blend in sRGB; `t` = 0 gives `self`.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let blend = |a: u8, b: u8| {
            let (a, b) = (f32::from(a), f32::from(b));
            (a + (b - a) * t).round() as u8
        };
        Self(
            blend(self.0, other.0),
            blend(self.1, other.1),
            blend(self.2, other.2),
        )
    }

    /// WCAG relative luminance, 0..=1.
    pub fn luminance(self) -> f32 {
        let linear = |channel: u8| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    /// Near-black or white, whichever has the higher WCAG contrast.
    pub fn text_color(self) -> Self {
        if self.contrast(Self::INK) >= self.contrast(Self::WHITE) {
            Self::INK
        } else {
            Self::WHITE
        }
    }

    /// WCAG contrast ratio, 1..=21.
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

const fn pick(light: u32, dark: u32, is_dark: bool) -> Rgb {
    Rgb::hex(if is_dark { dark } else { light })
}

// The palettes below vary lightness along with hue: that keeps them apart under simulated
// protanopia, deuteranopia and tritanopia. Light fills carry dark text and dark fills white text.

/// Fill for a file of `category`.
pub fn category_color(category: Category, dark: bool) -> Rgb {
    let (light, deep) = match category {
        Category::Video => (0xA283D0, 0x685AA1),
        Category::Image => (0x98AD56, 0x515F00),
        Category::Audio => (0xDB89B3, 0x805170),
        Category::Document => (0x91ACE4, 0x254C85),
        Category::Archive => (0xEFCE74, 0x5B430B),
        Category::DiskImage => (0xF8AD7F, 0x9D6522),
        Category::Program => (0xD27773, 0x98473D),
        Category::Code => (0x7AD39E, 0x006D4A),
        Category::Data => (0x1AB2BA, 0x097F8E),
        Category::System => (0xB2BAC6, 0x424850),
        Category::Other => (0xD4D1CB, 0x7A7266),
    };
    pick(light, deep, dark)
}

/// Fill for nesting `depth`, cycling through the classic SpaceMonger-style sequence of hues.
pub fn depth_color(depth: usize, dark: bool) -> Rgb {
    const HUES: [(u32, u32); 8] = [
        (0xD98187, 0x82394A),
        (0xFDC3A2, 0x9F632A),
        (0xB09E52, 0x655918),
        (0xB0E29C, 0x4A7843),
        (0x35B3AE, 0x0E5659),
        (0xA2D4FF, 0x416FA4),
        (0xA390DB, 0x51438A),
        (0xF7BCE7, 0x8A5587),
    ];
    let (light, deep) = HUES[depth % HUES.len()];
    pick(light, deep, dark)
}

/// Upper age limit in days, legend label, light and dark fill; newest first.
const AGES: [(i64, &str, u32, u32); 6] = [
    (7, "Past week", 0xE5806A, 0xA8432F),
    (30, "Past month", 0xF2AC66, 0x925410),
    (182, "Past 6 months", 0xEBD07A, 0x74600F),
    (365, "Past year", 0xA6CD92, 0x3E6B3A),
    (3 * 365, "Past 3 years", 0x6CBDC2, 0x176C76),
    (i64::MAX, "Older", 0x86A5DC, 0x345089),
];
const UNKNOWN_AGE: (u32, u32) = (0xBDC0C5, 0x55595F);

/// Fill by last-write age: recently changed files are warm, old ones cool, unknown neutral grey.
pub fn age_color(modified: Option<u32>, now: i64, dark: bool) -> Rgb {
    let known = modified.and_then(|modified| {
        let days = now.saturating_sub(i64::from(modified)) / 86_400;
        AGES.iter().find(|&&(limit, ..)| days < limit)
    });
    let (light, deep) = known.map_or(UNKNOWN_AGE, |&(_, _, light, deep)| (light, deep));
    pick(light, deep, dark)
}

/// Legend entries for [`age_color`], newest first, e.g. `("Past week", colour)`.
pub fn age_legend(dark: bool) -> Vec<(&'static str, Rgb)> {
    AGES.iter()
        .map(|&(_, label, light, deep)| (label, pick(light, deep, dark)))
        .chain([("Unknown", pick(UNKNOWN_AGE.0, UNKNOWN_AGE.1, dark))])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn assert_readable(color: Rgb) {
        let contrast = color.contrast(color.text_color());
        assert!(contrast >= 4.5, "{color:?} has contrast {contrast}");
    }

    /// Redmean approximation of perceived difference, 0..=765.
    fn difference(a: Rgb, b: Rgb) -> f32 {
        let red = (f32::from(a.0) + f32::from(b.0)) / 2.0;
        let square = |a: u8, b: u8| (f32::from(a) - f32::from(b)).powi(2);
        ((2.0 + red / 256.0) * square(a.0, b.0)
            + 4.0 * square(a.1, b.1)
            + (2.0 + (255.0 - red) / 256.0) * square(a.2, b.2))
        .sqrt()
    }

    #[test]
    fn extensions_are_unique_and_lowercase() {
        let mut seen = HashMap::new();
        for (ext, category) in extensions() {
            assert_eq!(ext, ext.to_lowercase());
            assert!(
                ext.len() <= 16,
                "the tree keeps no extension as long as {ext}"
            );
            assert_eq!(seen.insert(ext, category), None, "{ext} is listed twice");
            assert_eq!(Category::of_extension(ext), category);
        }
    }

    #[test]
    fn classifies_what_fills_real_disks() {
        for (list, expected) in [
            ("mp4 mkv mts webm", Category::Video),
            ("jpg png psd cr3 heic", Category::Image),
            ("mp3 flac wav wem", Category::Audio),
            ("pdf docx xlsx txt md log", Category::Document),
            ("zip 7z rar cab bak", Category::Archive),
            ("iso vhdx vmdk vdi wim esd msi", Category::DiskImage),
            ("exe dll pdb lib obj rlib node", Category::Program),
            ("rs ts js cpp py html", Category::Code),
            ("pak vpk bsa ucas wad pst ost json", Category::Data),
            ("gguf safetensors onnx pt sqlite", Category::Data),
            ("sys mui cat etl evtx dmp tmp ttf", Category::System),
            ("", Category::Other),
            ("qwertyuiop EXE \u{1F4BE} a.b", Category::Other),
        ] {
            for ext in list.split(' ') {
                assert_eq!(Category::of_extension(ext), expected, "{ext}");
            }
        }
    }

    #[test]
    fn labels_are_distinct() {
        let labels: std::collections::HashSet<_> =
            Category::ALL.into_iter().map(Category::label).collect();
        assert_eq!(labels.len(), Category::ALL.len());
    }

    #[test]
    fn category_colors_are_readable_and_distinct() {
        for dark in [false, true] {
            for (index, &category) in Category::ALL.iter().enumerate() {
                let color = category_color(category, dark);
                assert_readable(color);
                for &other in &Category::ALL[index + 1..] {
                    let gap = difference(color, category_color(other, dark));
                    assert!(gap > 45.0, "{category:?} {other:?} {dark} {gap}");
                }
            }
        }
    }

    #[test]
    fn depth_colors_cycle_and_contrast_with_neighbors() {
        for dark in [false, true] {
            assert_eq!(depth_color(0, dark), depth_color(8, dark));
            depth_color(usize::MAX, dark);
            for depth in 0..8 {
                let color = depth_color(depth, dark);
                assert_readable(color);
                let gap = difference(color, depth_color(depth + 1, dark));
                assert!(gap > 90.0, "{depth} {dark} {gap}");
            }
        }
    }

    #[test]
    fn age_colors_match_the_legend() {
        let now = 1_773_014_400_i64;
        for dark in [false, true] {
            let legend = age_legend(dark);
            let at = |days: i64| age_color(u32::try_from(now - days * 86_400).ok(), now, dark);
            for (days, label) in [
                (-400, "Past week"),
                (0, "Past week"),
                (6, "Past week"),
                (7, "Past month"),
                (100, "Past 6 months"),
                (300, "Past year"),
                (1000, "Past 3 years"),
                (9000, "Older"),
            ] {
                let entry = legend.iter().find(|entry| entry.0 == label).unwrap();
                assert_eq!(at(days), entry.1, "{days}");
            }
            assert_eq!(age_color(None, now, dark), legend.last().unwrap().1);
            age_color(Some(1), i64::MAX, dark);
            age_color(Some(u32::MAX), i64::MIN, dark);
            for (index, &(_, color)) in legend.iter().enumerate() {
                assert_readable(color);
                for other in &legend[index + 1..] {
                    assert!(difference(color, other.1) > 45.0, "{index} {}", other.0);
                }
            }
        }
    }

    #[test]
    fn blends_and_measures() {
        let (black, white) = (Rgb(0, 0, 0), Rgb(255, 255, 255));
        assert_eq!(black.mix(white, 0.0), black);
        assert_eq!(black.mix(white, 1.0), white);
        assert_eq!(black.mix(white, 0.5), Rgb(128, 128, 128));
        assert_eq!(black.mix(white, 7.0), white);
        assert_eq!(black.mix(white, f32::NAN), black);
        assert_eq!(black.luminance(), 0.0);
        assert!((white.luminance() - 1.0).abs() < 1e-5);
        assert!((black.contrast(white) - 21.0).abs() < 1e-3);
        assert_eq!(black.text_color(), white);
        assert_eq!(white.text_color(), Rgb::INK);
    }
}
