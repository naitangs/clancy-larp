#[path = "../build_support/shader_sources.rs"]
mod shader_sources;

#[test]
fn missing_replacement_sources_are_an_error() {
    let root = std::env::temp_dir().join(format!(
        "clancy-build-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("temporary test directory");
    let missing = root.join("missing-replacement-sources");
    let error = shader_sources::source_files(&missing).unwrap_err();
    let _ = std::fs::remove_dir_all(&root);
    assert!(error.contains("cannot read replacement shader sources"));
    assert!(error.contains(&*missing.to_string_lossy()));
}

#[test]
fn an_error_while_listing_is_an_error() {
    let sources = std::path::Path::new("shaders/replace");
    let entries = vec![
        Ok(sources.join("0123456789abcdef.compute.views")),
        Err(std::io::Error::other("injected read error")),
        Ok(sources.join("fedcba9876543210.pixel.hlsl")),
    ];
    let error = shader_sources::collect_paths(sources, entries.into_iter()).unwrap_err();
    assert!(error.contains("cannot enumerate replacement shader sources"));
    assert!(error.contains("injected read error"));
}

#[test]
fn a_full_listing_keeps_every_path() {
    let sources = std::path::Path::new("shaders/replace");
    let paths = vec![
        sources.join("0123456789abcdef.compute.views"),
        sources.join("fedcba9876543210.pixel.hlsl"),
    ];
    let listed = shader_sources::collect_paths(sources, paths.clone().into_iter().map(Ok)).unwrap();
    assert_eq!(listed, paths);
}

/// AMD's Windows driver removes the device (0x887A0020) when it compiles a program with a
/// function call left in its DXIL, and the pipeline workers share that device with the title:
/// no replacement may keep a function out of line.
#[test]
fn no_replacement_keeps_a_function_out_of_line() {
    let shaders = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders");
    let sources: Vec<_> = ["replace", "replace-unguarded"]
        .into_iter()
        .flat_map(|dir| shader_sources::source_files(&shaders.join(dir)).unwrap())
        .filter(|path| path.extension().is_some_and(|e| e == "hlsl" || e == "hlsli"))
        .collect();
    assert!(!sources.is_empty());
    for path in sources {
        let source = std::fs::read_to_string(&path).unwrap();
        // Code only: a comment may name the attribute.
        let code = source.lines().any(|line| line.split("//").next().unwrap().contains("noinline"));
        assert!(!code, "{}", path.display());
    }
}

/// Each source kept from before its hit reads were guarded (`shaders/replace-unguarded`) is
/// one of a replacement in `shaders/replace` (the build takes it as that one's variant), which
/// differs from it and has its hit reads behind a `[branch]`.
#[test]
fn every_unguarded_source_has_its_replacement() {
    let shaders = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders");
    let kept: Vec<_> = shader_sources::source_files(&shaders.join("replace-unguarded"))
        .unwrap()
        .into_iter()
        .filter(|path| path.extension().is_some_and(|e| e == "hlsl"))
        .collect();
    assert!(!kept.is_empty());
    for path in kept {
        let name = path.file_name().unwrap();
        let guarded = shaders.join("replace").join(name);
        assert!(guarded.is_file(), "{} has no replacement {}", path.display(), guarded.display());
        let old = std::fs::read_to_string(&path).unwrap();
        let new = std::fs::read_to_string(&guarded).unwrap();
        assert_ne!(old, new, "{} is the same as its replacement", path.display());
        assert!(new.contains("[branch]"), "{} has no branch on a hit", guarded.display());
    }
}

/// The getters D3D12 defines only for a committed hit.
const HIT_ONLY: [&str; 11] = [
    "CommittedInstanceIndex",
    "CommittedInstanceID",
    "CommittedInstanceContributionToHitGroupIndex",
    "CommittedGeometryIndex",
    "CommittedPrimitiveIndex",
    "CommittedTriangleFrontFace",
    "CommittedTriangleBarycentrics",
    "CommittedObjectRayOrigin",
    "CommittedObjectRayDirection",
    "CommittedObjectToWorld",
    "CommittedWorldToObject",
];

/// `source` with its comments made spaces (lines kept).
fn without_comments(source: &str) -> String {
    let b = source.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            let end = source[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            out.extend(b[i..end].iter().map(|&c| if c == b'\n' { b'\n' } else { b' ' }));
            i = end;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty())
}

/// The reads of `code` of a hit-only getter that no enclosing block's `if` tests the hit for:
/// `COMMITTED_TRIANGLE_HIT`, `CommittedStatus()`, or a variable set from `CommittedStatus()`.
/// Each as its line number and getter.
fn unguarded_hit_reads(code: &str) -> Vec<(usize, String)> {
    let mut status: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for statement in code.split(';') {
        if statement.contains(".CommittedStatus()")
            && let Some((left, _)) = statement.split_once('=')
            && let Some(name) = words(left).last()
        {
            status.insert(name);
        }
    }
    let tests_hit = |header: &str| {
        words(header).any(|w| w == "if")
            && (header.contains("COMMITTED_TRIANGLE_HIT")
                || header.contains("CommittedStatus()")
                || words(header).any(|w| status.contains(w)))
    };
    let mut headers: Vec<&str> = Vec::new();
    let mut since = 0;
    let mut found = Vec::new();
    let bytes = code.as_bytes();
    for (at, &c) in bytes.iter().enumerate() {
        match c {
            b'{' => {
                headers.push(&code[since..at]);
                since = at + 1;
            }
            b'}' => {
                headers.pop();
                since = at + 1;
            }
            b';' => since = at + 1,
            b'.' => {
                let rest = &code[at + 1..];
                if let Some(getter) = HIT_ONLY.iter().find(|g| rest.starts_with(**g))
                    && !headers.iter().any(|h| tests_hit(h))
                {
                    found.push((code[..at].matches('\n').count() + 1, (*getter).to_owned()));
                }
            }
            _ => {}
        }
    }
    found
}

/// shaders/replace/README.md "Ray query hits": no replacement reads a committed hit's
/// instance, geometry, primitive, face or barycentrics outside a block that tests the hit.
#[test]
fn every_hit_read_is_behind_a_hit_test() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    let mut found = Vec::new();
    let mut reads = 0;
    for path in shader_sources::source_files(&dir).unwrap() {
        if !path.extension().is_some_and(|e| e == "hlsl" || e == "hlsli") {
            continue;
        }
        let code = without_comments(&std::fs::read_to_string(&path).unwrap());
        reads += HIT_ONLY.iter().map(|g| code.matches(&format!(".{g}")).count()).sum::<usize>();
        for (line, getter) in unguarded_hit_reads(&code) {
            found.push(format!("{}:{line}: {getter}", path.display()));
        }
    }
    assert!(reads > 0);
    assert!(found.is_empty(), "hit reads with no hit test around them:\n{}", found.join("\n"));
}

#[test]
fn a_hit_read_outside_a_hit_test_is_found() {
    let code = "bool hit = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT;\nuint g = q.CommittedGeometryIndex();\n\
                [branch]\nif (hit)\n{\n    uint p = q.CommittedPrimitiveIndex();\n}\n\
                uint i = hit ? q.CommittedInstanceIndex() : 0u;\n";
    let found = unguarded_hit_reads(code);
    assert_eq!(
        found,
        vec![(2, "CommittedGeometryIndex".to_owned()), (8, "CommittedInstanceIndex".to_owned())]
    );
}

/// What a line of the guard's change may be, once its names are `I`: the hit reads themselves,
/// the branch on the hit, the miss's values, and the copies the reads went through.
fn guard_shape(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() || line.contains(".Committed") {
        return true;
    }
    let mut shape = String::new();
    let mut word = String::new();
    let keep = ["uint", "float", "float2", "bool", "if", "else", "false", "x", "y", "branch"];
    for c in line.chars().chain(Some(' ')) {
        if c.is_ascii_alphanumeric() || c == '_' || (c == '.' && word.starts_with(|d: char| d.is_ascii_digit())) {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            let numeric = word.starts_with(|d: char| d.is_ascii_digit());
            shape.push_str(if numeric || keep.contains(&word.as_str()) { &word } else { "I" });
            word.clear();
        }
        if c != ' ' {
            shape.push(c);
        }
    }
    [
        "{", "}", "else", "[branch]", "if(I)", "I=I;", "I=I.x;", "I=I.y;", "I=I==1u;", "I=I<<8u;", "uintI;",
        "floatI;", "boolI;", "float2I;", "I=0u;", "I=0.0f;", "I=false;", "uintI=0u;", "floatI=0.0f;",
        "boolI=false;", "float2I=0.0f.xx;",
    ]
    .contains(&shape.as_str())
}

/// The places `old` and `new` differ, as ranges of their lines: equal lines are passed by, and
/// after a difference both go on from the nearest place where six lines agree again.
fn differences<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Vec<&'a str>, Vec<&'a str>)> {
    const AGREE: usize = 6;
    let same = |a: usize, b: usize| {
        (0..AGREE).all(|k| match (old.get(a + k), new.get(b + k)) {
            (Some(x), Some(y)) => x == y,
            (None, None) => true,
            _ => false,
        })
    };
    let (mut i, mut j) = (0, 0);
    let mut found = Vec::new();
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            i += 1;
            j += 1;
            continue;
        }
        let step = (1..=old.len() + new.len() - i - j)
            .find_map(|d| (0..=d).map(|a| (a, d - a)).find(|&(a, b)| i + a <= old.len() && j + b <= new.len() && same(i + a, j + b)))
            .unwrap_or((old.len() - i, new.len() - j));
        found.push((old[i..i + step.0].to_vec(), new[j..j + step.1].to_vec()));
        i += step.0;
        j += step.1;
    }
    found
}

/// Each kept source differs from its guarded replacement only in the guard: every place they
/// differ reads a committed hit (or branches on one) and has nothing but such reads, the
/// branch, the miss's values and the copies the reads went through. A change made to one of
/// them alone fails here.
#[test]
fn the_unguarded_sources_differ_from_their_replacements_only_in_the_guard() {
    let shaders = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders");
    let mut kept = 0;
    for path in shader_sources::source_files(&shaders.join("replace-unguarded")).unwrap() {
        if !path.extension().is_some_and(|e| e == "hlsl") {
            continue;
        }
        kept += 1;
        let old = std::fs::read_to_string(&path).unwrap();
        let new = std::fs::read_to_string(shaders.join("replace").join(path.file_name().unwrap())).unwrap();
        let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let places = differences(&old, &new);
        assert!(!places.is_empty(), "{}", path.display());
        for (was, is) in places {
            let lines: Vec<&str> = was.iter().chain(&is).copied().collect();
            assert!(
                lines.iter().any(|l| l.contains(".Committed") || l.trim() == "[branch]"),
                "{}: a difference that is not the guard:\n-{}\n+{}",
                path.display(),
                was.join("\n-"),
                is.join("\n+")
            );
            let other: Vec<&&str> = lines.iter().filter(|l| !guard_shape(l)).collect();
            assert!(other.is_empty(), "{}: lines that are not the guard's: {other:?}", path.display());
        }
    }
    assert_eq!(kept, 13);
}

#[test]
fn a_change_beside_the_guard_is_told_apart() {
    let filler: Vec<String> = (0..20).map(|k| format!("x{k} = y{k} + 1u;")).collect();
    let mut old: Vec<&str> = filler.iter().map(String::as_str).collect();
    old.insert(3, "uint _1 = q.CommittedGeometryIndex();");
    let mut new: Vec<&str> = filler.iter().map(String::as_str).collect();
    new.splice(3..3, ["[branch]", "if (_0)", "{", "_1 = q.CommittedGeometryIndex();", "}"]);
    let places = differences(&old, &new);
    assert_eq!(places.len(), 1);
    assert!(places[0].0.iter().chain(&places[0].1).all(|l| guard_shape(l)));
    // A change of its own, far from the guard: a place with no hit read.
    let mut far = new.clone();
    far[18] = "x13 = y13 + 2u;";
    let places = differences(&old, &far);
    assert_eq!(places.len(), 2);
    assert!(!places[1].0.iter().chain(&places[1].1).any(|l| l.contains(".Committed")));
    // Next to it: the same place, with a line that is not the guard's.
    let mut near = new.clone();
    near[9] = "x4 = y4 + 2u;";
    let places = differences(&old, &near);
    assert_eq!(places.len(), 1);
    assert!(!places[0].0.iter().chain(&places[0].1).all(|l| guard_shape(l)));
}
