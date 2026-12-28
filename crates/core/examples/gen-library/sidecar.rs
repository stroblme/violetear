//! XMP sidecars in the forms darktable and digiKam write, a rating, a colour label and
//! hierarchical tags each.
//!
//! The forms follow a darktable sidecar from its test repository and a digiKam one from
//! metadata-extractor's test images, with the aliases digiKam's default mapping adds, a RAW's
//! sidecar among them, as darktable keeps one beside every file it imports.

/// Each sidecar's photo, relative to the library root, and what it says.
pub fn sidecars() -> [(&'static str, String); 5] {
    let by_darktable = |rel: &'static str, rating, label, tags: &[&str]| {
        (rel, darktable(rel, rating, label, tags))
    };
    let by_digikam = |rel: &'static str, rating, label, number, tags: &[&str]| {
        (rel, digikam(rating, label, number, tags))
    };
    [
        by_darktable(
            "2025/2025-08 Alps/IMG_0102.CR3",
            5,
            2,
            &["nature/mountains", "trips/alps"],
        ),
        by_darktable(
            "2025/2025-08 Alps/Panoramas/IMG_0203.JPG",
            3,
            3,
            &["nature/mountains/sunset"],
        ),
        by_digikam(
            "2025/2025-03 Lisbon/DSCF0002.JPG",
            4,
            "Red",
            1,
            &["places/portugal/lisbon", "trips/lisbon"],
        ),
        by_digikam(
            "2026/2026-01 Family/IMG_0302.JPG",
            2,
            "Yellow",
            3,
            &["people/family"],
        ),
        by_digikam(
            "2026/2026-05 Coast/DSCF0405.JPG",
            1,
            "Purple",
            6,
            &["places/spain/coast", "nature/sea"],
        ),
    ]
}

/// Lightroom's `<stem>.xmp` of a RAW, relative to the library root, and what it holds. It names no
/// extension, as not every tool that writes one does, so a walk looks for another RAW of the stem.
pub const LIGHTROOM: (&str, &str) = (
    "2025/2025-08 Alps/IMG_0106.xmp",
    r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 5.6-c140">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   crs:Exposure2012="+0.35">
   <dc:rights>
    <rdf:Alt>
     <rdf:li xml:lang="x-default">© Eiger</rdf:li>
    </rdf:Alt>
   </dc:rights>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#,
);

/// darktable's form: `xmp:Rating`, its own `colorlabels` (0 red to 4 purple), and the tags as
/// `lr:hierarchicalSubject` with `|` beside its own `darktable|format|<ext>`, every level of
/// each in `dc:subject`.
fn darktable(rel: &str, rating: u8, label: u8, tags: &[&str]) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bars: Vec<String> = tags
        .iter()
        .map(|t| t.replace('/', "|"))
        .chain([format!("darktable|format|{ext}")])
        .collect();
    let mut levels: Vec<&str> = Vec::new();
    for level in bars.iter().flat_map(|t| t.split('|')) {
        if !levels.contains(&level) {
            levels.push(level);
        }
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmlns:darktable="http://darktable.sf.net/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
   xmp:Rating="{rating}"
   xmpMM:DerivedFrom="{name}"
   darktable:import_timestamp="63879912000000000"
   darktable:change_timestamp="-1"
   darktable:export_timestamp="-1"
   darktable:print_timestamp="-1"
   darktable:xmp_version="5"
   darktable:raw_params="0"
   darktable:auto_presets_applied="0"
   darktable:history_end="0"
   darktable:iop_order_version="0">
   <darktable:colorlabels>
    <rdf:Seq>
     <rdf:li>{label}</rdf:li>
    </rdf:Seq>
   </darktable:colorlabels>
   <darktable:masks_history>
    <rdf:Seq/>
   </darktable:masks_history>
   <darktable:history>
    <rdf:Seq/>
   </darktable:history>
   <dc:subject>
    <rdf:Bag>
{levels}    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
{bars}    </rdf:Bag>
   </lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#,
        levels = items(&levels, |t| t.to_string()),
        bars = items(&bars, |t| t.to_string()),
    )
}

/// digiKam's form: `xmp:Rating` with ACDSee's and Microsoft's copies, the label by name in
/// `xmp:Label` and by number in its own `ColorLabel` and `photoshop:Urgency`, and the tags as its
/// own `TagsList` and Microsoft's keywords with `/`, Lightroom's and MediaPro's with `|`, and their
/// last level in `dc:subject`.
fn digikam(rating: u8, label: &str, number: u8, tags: &[&str]) -> String {
    let microsoft = [0, 1, 25, 50, 75, 99][usize::from(rating)];
    format!(
        r#"<?xpacket begin="{bom}" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:digiKam="http://www.digikam.org/ns/1.0/"
    xmlns:MicrosoftPhoto="http://ns.microsoft.com/photo/1.0/"
    xmlns:acdsee="http://ns.acdsee.com/iptc/1.0/"
    xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:mediapro="http://ns.iview-multimedia.com/mediapro/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
   xmp:CreatorTool="digiKam-8.6.0"
   xmp:Rating="{rating}"
   acdsee:rating="{rating}"
   MicrosoftPhoto:Rating="{microsoft}"
   xmp:Label="{label}"
   digiKam:ColorLabel="{number}"
   photoshop:Urgency="{number}">
   <digiKam:TagsList>
    <rdf:Seq>
{slashes}    </rdf:Seq>
   </digiKam:TagsList>
   <MicrosoftPhoto:LastKeywordXMP>
    <rdf:Bag>
{slashes}    </rdf:Bag>
   </MicrosoftPhoto:LastKeywordXMP>
   <lr:hierarchicalSubject>
    <rdf:Bag>
{bars}    </rdf:Bag>
   </lr:hierarchicalSubject>
   <mediapro:CatalogSets>
    <rdf:Bag>
{bars}    </rdf:Bag>
   </mediapro:CatalogSets>
   <dc:subject>
    <rdf:Bag>
{leaves}    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#,
        bom = '\u{FEFF}',
        slashes = items(tags, |t| t.to_string()),
        bars = items(tags, |t| t.replace('/', "|")),
        leaves = items(tags, |t| t.rsplit('/').next().unwrap_or(t).to_string()),
    )
}

/// `<rdf:li>` lines, one a tag as `each` spells it.
fn items(tags: &[impl AsRef<str>], each: impl Fn(&str) -> String) -> String {
    tags.iter()
        .map(|t| format!("     <rdf:li>{}</rdf:li>\n", each(t.as_ref())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use violetear_core::{Label, Meta, sidecar};

    #[test]
    fn the_sidecars_read_as_written_and_keep_darktables_own_tags() {
        let expected = [
            (5, Label::Green, &["nature/mountains", "trips/alps"][..]),
            (3, Label::Blue, &["nature/mountains/sunset"]),
            (4, Label::Red, &["places/portugal/lisbon", "trips/lisbon"]),
            (2, Label::Yellow, &["people/family"]),
            (1, Label::Purple, &["places/spain/coast", "nature/sea"]),
        ];
        let dir = tempfile::tempdir().unwrap();
        let photo = |rel: &str| dir.path().join(rel.rsplit('/').next().unwrap());
        for ((rel, xmp), (rating, label, tags)) in sidecars().into_iter().zip(expected) {
            std::fs::write(sidecar::path_for(&photo(rel)), xmp).unwrap();
            let meta = Meta {
                rating: Some(rating),
                label: Some(label),
                tags: tags.iter().map(|t| t.to_string()).collect(),
                ..Meta::default()
            };
            assert_eq!(sidecar::read(&photo(rel)).unwrap(), meta, "{rel}");
        }

        let raw = photo("IMG_0102.CR3");
        let mut meta = sidecar::read(&raw).unwrap();
        meta.tags.push("people/guide".into());
        sidecar::write(&raw, &meta).unwrap();
        let text = std::fs::read_to_string(sidecar::path_for(&raw)).unwrap();
        assert!(
            text.contains("<rdf:li>darktable|format|cr3</rdf:li>"),
            "{text}"
        );
        assert_eq!(sidecar::read(&raw).unwrap(), meta);

        let (rel, xmp) = LIGHTROOM;
        std::fs::write(photo(rel), xmp).unwrap();
        let raw = photo(rel).with_extension("CR3");
        assert_eq!(sidecar::read(&raw).unwrap().copyright, "© Eiger");
    }
}
