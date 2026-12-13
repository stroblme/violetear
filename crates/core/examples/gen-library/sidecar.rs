//! XMP sidecars in the forms darktable and digiKam write, a rating, a colour label and
//! hierarchical tags each.
//!
//! The forms are as these tools are known to write them and still unchecked against their
//! current releases, a RAW's sidecar among them, as darktable keeps one beside every file it
//! imports.

/// Each sidecar's photo, relative to the library root, and what it says.
pub fn sidecars() -> [(&'static str, String); 5] {
    [
        (
            "2025/2025-08 Alps/IMG_0102.CR3",
            darktable(5, 2, &["nature/mountains", "trips/alps"]),
        ),
        (
            "2025/2025-08 Alps/Panoramas/IMG_0203.JPG",
            darktable(3, 3, &["nature/mountains/sunset"]),
        ),
        (
            "2025/2025-03 Lisbon/DSCF0002.JPG",
            digikam(4, "Red", 1, &["places/portugal/lisbon", "trips/lisbon"]),
        ),
        (
            "2026/2026-01 Family/IMG_0302.JPG",
            digikam(2, "Yellow", 3, &["people/family"]),
        ),
        (
            "2026/2026-05 Coast/DSCF0405.JPG",
            digikam(1, "Purple", 6, &["places/spain/coast", "nature/sea"]),
        ),
    ]
}

/// darktable's form: `xmp:Rating`, its own `colorlabels` (0 red to 4 purple) and the tags as
/// `lr:hierarchicalSubject` with `|`, their last level in `dc:subject`.
fn darktable(rating: u8, label: u8, tags: &[&str]) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:darktable="http://darktable.sf.net/"
   xmp:Rating="{rating}"
   darktable:xmp_version="5">
   <darktable:colorlabels>
    <rdf:Seq>
     <rdf:li>{label}</rdf:li>
    </rdf:Seq>
   </darktable:colorlabels>
   <dc:subject>
    <rdf:Bag>
{leaves}    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
{bars}    </rdf:Bag>
   </lr:hierarchicalSubject>
   <darktable:history>
    <rdf:Seq/>
   </darktable:history>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#,
        leaves = items(tags, |t| t.rsplit('/').next().unwrap_or(t).to_string()),
        bars = items(tags, |t| t.replace('/', "|")),
    )
}

/// digiKam's form: `xmp:Rating`, the label by name in `xmp:Label` and by number in its own
/// `ColorLabel`, and the tags as its own `TagsList` with `/` beside Lightroom's `|` form.
fn digikam(rating: u8, label: &str, number: u8, tags: &[&str]) -> String {
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:digiKam="http://www.digikam.org/ns/1.0/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
   xmp:Rating="{rating}"
   xmp:Label="{label}"
   digiKam:ColorLabel="{number}">
   <digiKam:TagsList>
    <rdf:Seq>
{slashes}    </rdf:Seq>
   </digiKam:TagsList>
   <lr:hierarchicalSubject>
    <rdf:Bag>
{bars}    </rdf:Bag>
   </lr:hierarchicalSubject>
   <dc:subject>
    <rdf:Bag>
{leaves}    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#,
        slashes = items(tags, |t| t.to_string()),
        bars = items(tags, |t| t.replace('/', "|")),
        leaves = items(tags, |t| t.rsplit('/').next().unwrap_or(t).to_string()),
    )
}

/// `<rdf:li>` lines, one a tag as `each` spells it.
fn items(tags: &[&str], each: impl Fn(&str) -> String) -> String {
    tags.iter()
        .map(|t| format!("     <rdf:li>{}</rdf:li>\n", each(t)))
        .collect()
}
