use super::locate::{self, Places, Root};
use super::*;

fn edit(save: &Save, changes: &[(&str, &str)]) -> Save {
    let c: Vec<(String, String)> = changes
        .iter()
        .map(|(p, v)| (p.to_string(), v.to_string()))
        .collect();
    let out = save.edit(&c).unwrap();
    Save::open(&out).unwrap()
}

fn value(save: &Save, path: &str) -> Scalar {
    save.leaf(path)
        .unwrap_or_else(|| panic!("no {path} in {:?}", paths(save)))
        .value
        .clone()
}

fn paths(save: &Save) -> Vec<&str> {
    save.leaves.iter().map(|l| l.path.as_str()).collect()
}

#[test]
fn json_edits_keep_the_rest_of_the_text() {
    let text = br#"{ "gold": 100, "name": "Bob", "speed": 1.5,
  "party": [ {"hp": 30}, {"hp": 45} ], "flags": {"boss": false}, "none": null }"#;
    let s = Save::open(text).unwrap();
    assert_eq!(s.format, Format::Json);
    assert_eq!(value(&s, "party[1].hp"), Scalar::Int(45));
    assert_eq!(value(&s, "flags.boss"), Scalar::Bool(false));
    let out = s
        .edit(&[
            ("gold".into(), "999999".into()),
            ("name".into(), "Robert \"Bob\"".into()),
            ("speed".into(), "3".into()),
            ("flags.boss".into(), "true".into()),
        ])
        .unwrap();
    let t = String::from_utf8(out.clone()).unwrap();
    assert!(
        t.contains(r#""gold": 999999, "name": "Robert \"Bob\"", "speed": 3.0,"#),
        "{t}"
    );
    assert!(t.contains("\n  \"party\""), "line breaks are kept: {t}");
    let s2 = Save::open(&out).unwrap();
    assert_eq!(value(&s2, "speed"), Scalar::Float(3.0));
    assert_eq!(value(&s2, "flags.boss"), Scalar::Bool(true));

    let err = s.edit(&[("gold".into(), "lots".into())]).unwrap_err();
    assert!(err.contains("isn't a number"), "{err}");
    let err = s.edit(&[("nope".into(), "1".into())]).unwrap_err();
    assert!(err.contains("no value at nope"), "{err}");
    let err = s.edit(&[("none".into(), "1".into())]).unwrap_err();
    assert!(err.contains("null"), "{err}");
}

#[test]
fn lzstring_matches_the_javascript_library() {
    // Worked by hand from lz-string's compressToBase64.
    assert_eq!(lzstring::compress_to_base64("a"), "IZA=");
    for text in [
        "a",
        "hello hello hello",
        r#"{"gold":100,"actors":[null,{"name":"ハロルド","hp":450}]}"#,
        &"abcabcabd".repeat(500),
        "😀 surrogate pairs",
    ] {
        let z = lzstring::compress_to_base64(text);
        assert_eq!(lzstring::decompress_from_base64(&z).as_deref(), Some(text));
    }
}

#[test]
fn rpg_maker_mv_and_mz_saves_round_trip() {
    let json = r#"{"system":{"_saveCount":3},"party":{"_gold":500,"_items":{"1":4}},"actors":{"_data":[null,{"_name":"Harold","_hp":450}]}}"#;
    let mv = lzstring::compress_to_base64(json);
    let s = Save::open(mv.as_bytes()).unwrap();
    assert_eq!(s.format, Format::RpgMakerMv);
    assert_eq!(value(&s, "party._items.1"), Scalar::Int(4));
    let s2 = edit(
        &s,
        &[
            ("party._gold", "99999"),
            ("actors._data[1]._name", "Haroldo"),
        ],
    );
    assert_eq!(s2.format, Format::RpgMakerMv);
    assert_eq!(value(&s2, "party._gold"), Scalar::Int(99999));
    assert_eq!(
        value(&s2, "actors._data[1]._name"),
        Scalar::Str("Haroldo".into())
    );

    // MZ: zlib bytes, and the same written as a string.
    let z = deflate(json.as_bytes());
    let latin1: Vec<u8> = z
        .iter()
        .map(|&b| b as char)
        .collect::<String>()
        .into_bytes();
    for (bytes, is_latin1) in [(z.clone(), false), (latin1, true)] {
        let s = Save::open(&bytes).unwrap();
        assert_eq!(s.format, Format::RpgMakerMz);
        assert_eq!(s.wrapper, Wrapper::Zlib { latin1: is_latin1 });
        let s2 = edit(&s, &[("party._gold", "12345")]);
        assert_eq!(value(&s2, "party._gold"), Scalar::Int(12345));
        assert_eq!(s2.wrapper, Wrapper::Zlib { latin1: is_latin1 });
    }

    // Base64 JSON.
    use base64::Engine as _;
    let b = base64::engine::general_purpose::STANDARD.encode(json);
    let s = Save::open(b.as_bytes()).unwrap();
    assert_eq!(s.format, Format::Base64Json);
    assert_eq!(
        value(&edit(&s, &[("party._gold", "7")]), "party._gold"),
        Scalar::Int(7)
    );
}

/// Ruby Marshal bytes for tests.
fn sym(out: &mut Vec<u8>, s: &str) {
    out.push(b':');
    out.push(s.len() as u8 + 5);
    out.extend(s.as_bytes());
}

#[test]
fn ruby_marshal_saves_list_and_edit_values() {
    let mut b = Vec::new();
    // Dump 0: header {} (VX Ace).
    b.extend([4, 8, b'{', 0]);
    // Dump 1: {:party => #<Game_Party @gold=500, @items={1=>3}, @name="Al">,
    //          :system => #<Game_System @speed=1.5, @on=true>, :big => 2**40}
    b.extend([4, 8, b'{', 3 + 5]);
    sym(&mut b, "party");
    b.push(b'o');
    sym(&mut b, "Game_Party");
    b.push(3 + 5);
    sym(&mut b, "@gold");
    b.extend([b'i', 2, 0xF4, 0x01]);
    sym(&mut b, "@items");
    b.extend([b'{', 1 + 5, b'i', 1 + 5, b'i', 3 + 5]);
    sym(&mut b, "@name");
    b.extend([b'I', b'"', 2 + 5, b'A', b'l', 1 + 5]);
    sym(&mut b, "E");
    b.push(b'T');
    sym(&mut b, "system");
    b.push(b'o');
    sym(&mut b, "Game_System");
    b.push(2 + 5);
    sym(&mut b, "@speed");
    b.extend([b'f', 3 + 5]);
    b.extend(b"1.5");
    // A symbol link back to :E is not needed; @on uses a new symbol.
    sym(&mut b, "@on");
    b.push(b'T');
    sym(&mut b, "big");
    b.extend([b'l', b'+', 3 + 5, 0, 0, 0, 0, 0, 1]);

    let s = Save::open(&b).unwrap();
    assert_eq!(s.format, Format::RubyMarshal);
    assert_eq!(value(&s, "[1].party.@gold"), Scalar::Int(500));
    assert_eq!(value(&s, "[1].party.@items.1"), Scalar::Int(3));
    assert_eq!(value(&s, "[1].party.@name"), Scalar::Str("Al".into()));
    assert_eq!(value(&s, "[1].system.@speed"), Scalar::Float(1.5));
    assert_eq!(value(&s, "[1].big"), Scalar::Int(1 << 40));

    let s2 = edit(
        &s,
        &[
            ("[1].party.@gold", "9999999"),
            ("[1].party.@items.1", "-200"),
            ("[1].party.@name", "Alexander"),
            ("[1].system.@speed", "2.25"),
            ("[1].system.@on", "false"),
            ("[1].big", "5"),
        ],
    );
    assert_eq!(value(&s2, "[1].party.@gold"), Scalar::Int(9_999_999));
    assert_eq!(value(&s2, "[1].party.@items.1"), Scalar::Int(-200));
    assert_eq!(
        value(&s2, "[1].party.@name"),
        Scalar::Str("Alexander".into())
    );
    assert_eq!(value(&s2, "[1].system.@speed"), Scalar::Float(2.25));
    assert_eq!(value(&s2, "[1].system.@on"), Scalar::Bool(false));
    assert_eq!(value(&s2, "[1].big"), Scalar::Int(5));

    let err = s
        .edit(&[("[1].party.@gold".into(), "5000000000".into())])
        .unwrap_err();
    assert!(err.contains("1073741823"), "{err}");
}

#[test]
fn ruby_numbers_are_packed_like_ruby() {
    for v in [
        0,
        1,
        122,
        123,
        255,
        256,
        -1,
        -123,
        -124,
        -256,
        -257,
        65536,
        -(1 << 30),
        (1 << 30) - 1,
    ] {
        let enc = marshal::encode(marshal::Style::Fixnum, &Scalar::Int(v)).unwrap();
        let mut dump = vec![4, 8];
        dump.extend(&enc);
        let s = Save::open(&dump).unwrap();
        assert_eq!(value(&s, "[0]"), Scalar::Int(v), "{v}: {enc:02x?}");
    }
}

/// Godot 4 variant bytes for tests.
fn g_str(out: &mut Vec<u8>, ty: u32, s: &str) {
    out.extend(ty.to_le_bytes());
    out.extend((s.len() as u32).to_le_bytes());
    out.extend(s.as_bytes());
    out.extend(std::iter::repeat_n(0, (4 - s.len() % 4) % 4));
}

fn g_int(out: &mut Vec<u8>, v: i32) {
    out.extend(2u32.to_le_bytes());
    out.extend(v.to_le_bytes());
}

#[test]
fn godot_variants_list_and_edit_values() {
    // {"gold": 100, "name": "Bob", "speed": 1.5, "pos": Vector2(1, 2),
    //  "inv": PackedInt32Array(4, 5), "done": true}
    let mut v = Vec::new();
    v.extend(27u32.to_le_bytes());
    v.extend(6u32.to_le_bytes());
    g_str(&mut v, 4, "gold");
    g_int(&mut v, 100);
    g_str(&mut v, 4, "name");
    g_str(&mut v, 4, "Bob");
    g_str(&mut v, 4, "speed");
    v.extend(3u32.to_le_bytes());
    v.extend(1.5f32.to_le_bytes());
    g_str(&mut v, 4, "pos");
    v.extend(5u32.to_le_bytes());
    v.extend(1f32.to_le_bytes());
    v.extend(2f32.to_le_bytes());
    g_str(&mut v, 4, "inv");
    v.extend(30u32.to_le_bytes());
    v.extend(2u32.to_le_bytes());
    v.extend(4i32.to_le_bytes());
    v.extend(5i32.to_le_bytes());
    g_str(&mut v, 4, "done");
    v.extend(1u32.to_le_bytes());
    v.extend(1u32.to_le_bytes());

    // store_var: a length, then the variant; twice.
    let mut file = Vec::new();
    for _ in 0..2 {
        file.extend((v.len() as u32).to_le_bytes());
        file.extend(&v);
    }
    let s = Save::open(&file).unwrap();
    assert_eq!(s.format, Format::GodotVariant);
    assert_eq!(value(&s, "[1].gold"), Scalar::Int(100));
    assert_eq!(value(&s, "[0].inv[1]"), Scalar::Int(5));
    assert_eq!(value(&s, "[0].done"), Scalar::Bool(true));

    let s2 = edit(
        &s,
        &[
            ("[0].name", "Roberta"),
            ("[0].gold", "5000000000"),
            ("[0].speed", "0.1"),
            ("[0].inv[0]", "99"),
            ("[1].gold", "7"),
        ],
    );
    assert_eq!(value(&s2, "[0].name"), Scalar::Str("Roberta".into()));
    assert_eq!(value(&s2, "[0].gold"), Scalar::Int(5_000_000_000));
    assert_eq!(value(&s2, "[0].speed"), Scalar::Float(0.1));
    assert_eq!(value(&s2, "[0].inv[0]"), Scalar::Int(99));
    assert_eq!(value(&s2, "[1].gold"), Scalar::Int(7));

    // var_to_bytes: one value without a length; paths drop the [0].
    let s = Save::open(&v).unwrap();
    assert_eq!(s.format, Format::GodotVariant);
    assert_eq!(value(&edit(&s, &[("gold", "1")]), "gold"), Scalar::Int(1));

    // Godot 3 numbers dictionaries 18.
    let mut g3 = Vec::new();
    g3.extend(18u32.to_le_bytes());
    g3.extend(1u32.to_le_bytes());
    g_str(&mut g3, 4, "hp");
    g_int(&mut g3, 30);
    let s = Save::open(&g3).unwrap();
    assert_eq!(value(&s, "hp"), Scalar::Int(30));

    let s = Save::open(b"GDEC\x01\x02\x03\x04\x05\x06\x07\x08").unwrap();
    assert_eq!(s.format, Format::Binary);
    assert!(s.notes[0].contains("encrypted"));
}

fn x(out: &mut Vec<u8>, s: &str) {
    out.push(b'X');
    out.extend((s.len() as u32).to_le_bytes());
    out.extend(s.as_bytes());
}

#[test]
fn renpy_saves_list_the_store_and_edit_it() {
    // (RevertableDict{"store.gold": 100, "store.name": "Eileen",
    //   "store.met": True, "store.hp": 2.5, "store.party": [1, 2]}, [log])
    let mut p = vec![0x80, 2];
    p.extend(b"crenpy.python\nRevertableDict\n");
    p.extend([b')', 0x81, b'q', 0, b'(']);
    x(&mut p, "store.gold");
    p.extend([b'K', 100]);
    x(&mut p, "store.name");
    x(&mut p, "Eileen");
    p.extend([b'q', 1]);
    x(&mut p, "store.met");
    p.push(0x88);
    x(&mut p, "store.hp");
    p.push(b'G');
    p.extend(2.5f64.to_be_bytes());
    x(&mut p, "store.party");
    p.extend([b']', b'(', b'K', 1, b'K', 2, b'e']);
    x(&mut p, "store.alias");
    p.extend([b'h', 1]);
    p.push(b'u');
    // The rollback log: old values, not listed.
    p.extend([b']', b'(', b'K', 50, b'e', 0x86, b'.']);

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("renpy_version", opts).unwrap();
    zip.write_all(b"8.3.0").unwrap();
    zip.start_file("log", opts).unwrap();
    zip.write_all(&p).unwrap();
    zip.start_file("signatures", opts).unwrap();
    zip.write_all(b"sig").unwrap();
    let file = zip.finish().unwrap().into_inner();

    let s = Save::open(&file).unwrap();
    assert_eq!(s.format, Format::RenPy);
    assert!(s.notes[0].contains("signed"));
    assert_eq!(value(&s, "store.gold"), Scalar::Int(100));
    assert_eq!(value(&s, "store.party[1]"), Scalar::Int(2));
    assert!(
        s.leaf("store.alias").is_none(),
        "a shared value is listed once"
    );
    assert_eq!(s.leaves.len(), 6, "{:?}", paths(&s));

    let s2 = edit(
        &s,
        &[
            ("store.gold", "70000"),
            ("store.name", "Eileen the Great"),
            ("store.met", "false"),
            ("store.hp", "99.5"),
            ("store.party[0]", "-5"),
        ],
    );
    assert_eq!(value(&s2, "store.gold"), Scalar::Int(70000));
    assert_eq!(
        value(&s2, "store.name"),
        Scalar::Str("Eileen the Great".into())
    );
    assert_eq!(value(&s2, "store.met"), Scalar::Bool(false));
    assert_eq!(value(&s2, "store.hp"), Scalar::Float(99.5));
    assert_eq!(value(&s2, "store.party[0]"), Scalar::Int(-5));
    let Wrapper::Zip { entries } = &s2.wrapper else {
        panic!()
    };
    let names: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(names, ["renpy_version", "log", "signatures"]);
}

#[test]
fn pickle_ints_use_the_smallest_opcode() {
    for v in [
        0,
        255,
        256,
        65535,
        65536,
        -1,
        i64::from(i32::MIN),
        1 << 40,
        -(1 << 40),
    ] {
        let mut p = vec![0x80, 2];
        p.extend(pickle::encode(pickle::Style::Int { long1: true }, &Scalar::Int(v)).unwrap());
        p.push(b'.');
        let l = pickle::leaves(&p).unwrap();
        assert_eq!(l[0].value, Scalar::Int(v), "{v}");
    }
}

#[test]
fn ini_files_keep_their_look() {
    let text = "; GameMaker\r\n[player]\r\ngold=\"100.000000\"\r\nname = \"Bob\"\r\nlevel=3\r\n\r\n[settings]\r\nfullscreen=true\r\n";
    let s = Save::open(text.as_bytes()).unwrap();
    assert_eq!(s.format, Format::Ini);
    assert_eq!(value(&s, "player.gold"), Scalar::Str("100.000000".into()));
    assert_eq!(value(&s, "player.level"), Scalar::Int(3));
    let out = s
        .edit(&[
            ("player.gold".into(), "5000".into()),
            ("player.level".into(), "40".into()),
            ("settings.fullscreen".into(), "false".into()),
        ])
        .unwrap();
    let t = String::from_utf8(out).unwrap();
    assert_eq!(
        t,
        "; GameMaker\r\n[player]\r\ngold=\"5000.000000\"\r\nname = \"Bob\"\r\nlevel=40\r\n\r\n[settings]\r\nfullscreen=false\r\n"
    );
}

#[test]
fn binary_files_are_edited_by_offset() {
    let mut b = vec![0u8; 16];
    b[4..8].copy_from_slice(&100i32.to_le_bytes());
    b[0] = 0xFF;
    let s = Save::open(&b).unwrap();
    assert_eq!(s.format, Format::Binary);
    let out = s.edit(&[("@0x4:i32".into(), "5000".into())]).unwrap();
    assert_eq!(&out[4..8], &5000i32.to_le_bytes());
    assert!(s.edit(&[("@14:i32".into(), "1".into())]).is_err());
    assert!(binary_path("0x4").is_err());

    let mut after = b.clone();
    after[8] = 1;
    assert_eq!(binary_changes(&b, &after), vec![(8, [0; 4], [1, 0, 0, 0])]);
}

#[test]
fn changes_between_two_reads_are_found() {
    let a = Save::open(br#"{"gold": 100, "hp": 30}"#).unwrap();
    let b = Save::open(br#"{"gold": 140, "hp": 30}"#).unwrap();
    assert_eq!(
        changes(&a, &b),
        vec![("gold".to_string(), Scalar::Int(100), Scalar::Int(140))]
    );
}

#[test]
fn saves_are_found_and_backed_up() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let game = t.join("Games").join("Hero Quest");
    let mk = |p: &std::path::Path, body: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    mk(&game.join("www/save/file1.rpgsave"), "x");
    mk(&game.join("www/save/global.rpgsave"), "x");
    mk(&game.join("www/data/Actors.json"), "x");
    mk(&game.join("Game.exe"), "x");
    let appdata = t.join("Roaming");
    mk(
        &appdata.join("Godot/app_userdata/Hero Quest/slot_1.dat"),
        "x",
    );
    mk(
        &appdata.join("Godot/app_userdata/Other Game/slot_1.dat"),
        "x",
    );
    mk(&appdata.join("HeroQuest/logs/run.log"), "x");
    let places = Places {
        game_dir: game.clone(),
        names: vec!["Game".into(), "Hero Quest".into()],
        app_data: Some(appdata.clone()),
        local_app_data: None,
        home: Some(t.join("home")),
    };
    let found = locate::find(&places);
    let mut names: Vec<String> = found
        .iter()
        .map(|f| format!("{:?}:{}/{}", f.root, f.dir, f.name))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "AppData:Godot/app_userdata/Hero Quest/slot_1.dat",
            "Game:www/save/file1.rpgsave",
            "Game:www/save/global.rpgsave",
        ]
    );

    assert!(locate::glob("file*.rpgsave", "File12.rpgsave"));
    assert!(!locate::glob("file*.rpgsave", "global.rpgsave"));
    assert!(locate::glob("slot_?.dat", "slot_1.dat"));
    std::thread::sleep(std::time::Duration::from_millis(20));
    mk(&game.join("www/save/file2.rpgsave"), "y");
    let newest = locate::newest(&places, Root::Game, "www/save", "file*.rpgsave").unwrap();
    assert!(newest.ends_with("file2.rpgsave"));
    assert!(locate::newest(&places, Root::Game, "../x", "*").is_err());

    let backups = t.join("backups");
    let saved = locate::write_with_backup(&newest, b"new", &backups).unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), b"y");
    assert_eq!(std::fs::read(&newest).unwrap(), b"new");
    assert_eq!(locate::latest_backup(&newest, &backups), Some(saved));
}
