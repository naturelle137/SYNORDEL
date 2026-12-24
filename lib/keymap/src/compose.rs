//! Letters with accents.

/// For each accent pairs of base letter and result.
const TABLE: &[(char, &str)] = &[
    (
        '´',
        "aáeéiíoóuúyýcćnńsślĺrŕzźgǵkḱmḿpṕwẃAÁEÉIÍOÓUÚYÝCĆNŃSŚLĹRŔZŹGǴKḰMḾPṔWẂüǘÜǗæǽÆǼøǿØǾåǻÅǺ",
    ),
    ('`', "aàeèiìoòuùnǹwẁyỳAÀEÈIÌOÒUÙNǸWẀYỲüǜÜǛ"),
    ('^', "aâeêiîoôuûcĉgĝhĥjĵsŝwŵyŷzẑAÂEÊIÎOÔUÛCĈGĜHĤJĴSŜWŴYŶZẐ"),
    ('~', "aãnñoõiĩuũyỹeẽvṽAÃNÑOÕIĨUŨYỸEẼVṼ"),
    ('¨', "aäeëiïoöuüyÿAÄEËIÏOÖUÜYŸ"),
];

/// `base` with `accent`, or `None` if there is no such letter.
pub fn compose(accent: char, base: char) -> Option<char> {
    let (_, pairs) = TABLE.iter().find(|(own, _)| *own == accent)?;
    let mut characters = pairs.chars();
    while let (Some(from), Some(to)) = (characters.next(), characters.next()) {
        if from == base {
            return Some(to);
        }
    }
    None
}
