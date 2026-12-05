# WeaveCraft app icon

`weavecraft.svg` is the canonical icon: woven threads: three wavy strands over and under two straight ones, in the
suite's three-colour style: Ink `#0b0b0c`, Paper `#f2f1ee` and the WeaveCraft colour `#2fb7a3`,
on a 512 tile with `rx=112`. It is a contributor draft; the ArtCraft team may replace it with an
engraved-creature icon like the other Crafting Apps'.

Every other file here is rendered from it by `cargo xtask icons` (craft-svg's bounded renderer and
craft-image-codecs) and committed, so packaging needs no tools: `hicolor/{16…512}/apps/*.png`,
`hicolor/scalable/apps/ai.storyteller.weavecraft.svg`, `weavecraft-1024.png`, `weavecraft.ico`
and `weavecraft.icns`. After changing the SVG, run `cargo xtask icons` and commit the results.
