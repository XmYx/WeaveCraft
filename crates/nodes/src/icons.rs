//! Which icon of the suite's set stands for each node type. The names are icons in craft-ui's
//! catalog; the app checks every one it is given. A node type without an entry of its own wears
//! its family's icon, so every type has one.

use crate::Family;

/// Node types whose icon is not their family's, by kind.
const BY_KIND: &[(&str, &str)] = &[
    ("ai.depth", "layers"),
    ("ai.segment", "lasso_select"),
    ("audio.compressor", "gauge"),
    ("audio.dc_block", "funnel"),
    ("audio.delay", "clock"),
    ("audio.expr", "fx"),
    ("audio.filter", "funnel"),
    ("audio.from_control", "route_curved"),
    ("audio.gain", "volume"),
    ("audio.level", "gauge"),
    ("audio.looper", "refresh"),
    ("audio.ltc_in", "clock"),
    ("audio.ltc_out", "clock"),
    ("audio.math", "plus"),
    ("audio.meter", "chart_line"),
    ("audio.mix", "blend"),
    ("audio.noise", "grid_small"),
    ("audio.osc", "chart_line"),
    ("audio.out", "volume"),
    ("audio.pan", "swap_horizontal"),
    ("audio.saturate", "flame"),
    ("audio.xfade", "blend"),
    ("control.adsr", "spline"),
    ("control.clamp", "ruler"),
    ("control.compare", "split"),
    ("control.curve", "spline"),
    ("control.expr", "fx"),
    ("control.function", "fx"),
    ("control.hold", "pin"),
    ("control.lag", "route_curved"),
    ("control.lfo", "chart_line"),
    ("control.logic", "toggle_right"),
    ("control.map", "scaling"),
    ("control.math", "plus"),
    ("control.mtof", "swap_horizontal"),
    ("control.osc_in", "radio"),
    ("control.osc_out", "radio"),
    ("control.quantise", "grid_small"),
    ("control.select", "list_numbered"),
    ("control.slew", "spline"),
    ("control.smooth", "route_curved"),
    ("control.touch_in", "pointer"),
    ("control.value", "adjustments"),
    ("data.dmx_out", "sun"),
    ("data.pixel_map_out", "grid_small"),
    ("data.note", "note"),
    ("data.record", "list_numbered"),
    ("data.text", "text"),
    ("data.websocket", "globe"),
    ("events.change", "refresh"),
    ("events.counter", "list_numbered"),
    ("events.metro", "clock"),
    ("events.random", "wand"),
    ("events.sequencer", "layout_grid"),
    ("events.toggle", "toggle_left"),
    ("events.trigger", "flag"),
    ("foley.debris", "grid_small"),
    ("foley.engine", "gauge"),
    ("foley.fire", "flame"),
    ("foley.footstep", "move"),
    ("foley.impact", "target"),
    ("foley.rain", "droplet"),
    ("foley.water", "droplet"),
    ("foley.whoosh", "wand"),
    ("foley.wind", "cloud"),
    ("geometry.attr_colour", "palette"),
    ("geometry.attr_create", "square_plus"),
    ("geometry.attr_delete", "trash"),
    ("geometry.attr_math", "plus"),
    ("geometry.attr_push", "move"),
    ("geometry.gltf", "file"),
    ("geometry.grid", "grid"),
    ("geometry.instance", "copy"),
    ("geometry.merge", "link"),
    ("geometry.noise", "grid_small"),
    ("geometry.path", "pen_tool"),
    ("geometry.path_draw", "pencil"),
    ("geometry.path_resample", "spline"),
    ("geometry.render", "image"),
    ("geometry.sphere", "circle"),
    ("geometry.transform", "move"),
    ("midi.notes", "list"),
    ("physics.particles", "sparkles"),
    ("spectral.analyze", "chart_line"),
    ("spectral.cross", "blend"),
    ("spectral.freeze", "lock"),
    ("spectral.gate", "funnel"),
    ("spectral.live_denoise", "brush_cleaning"),
    ("spectral.live_dialogue", "mic"),
    ("spectral.live_split", "split"),
    ("spectral.pitch", "sort_ascending"),
    ("splat.blob", "circle_filled"),
    ("splat.clean", "brush_cleaning"),
    ("splat.crop", "crop"),
    ("splat.cross", "blend"),
    ("splat.from_points", "scan"),
    ("splat.render", "image"),
    ("splat.transform", "move"),
    ("texture.blend", "blend"),
    ("texture.blur", "droplet"),
    ("texture.clip_deck", "layers"),
    ("texture.composite", "layers"),
    ("texture.crop", "crop"),
    ("texture.curves", "adjustment_curves"),
    ("texture.displace", "text_warp"),
    ("texture.feedback", "refresh"),
    ("texture.fulldome", "circle"),
    ("texture.gradient", "gradient"),
    ("texture.key", "layer_mask"),
    ("texture.levels", "adjustment_levels"),
    ("texture.lut", "adjustment_color_lookup"),
    ("texture.mirror", "symmetry_vertical"),
    ("texture.movie", "play"),
    ("texture.noise", "grid_small"),
    ("texture.out", "monitor"),
    ("texture.panorama_view", "globe"),
    ("texture.scope", "chart_line"),
    ("texture.sequence", "layers"),
    ("texture.shader", "fx"),
    ("texture.shape", "pentagon"),
    ("texture.solid", "square"),
    ("texture.spectrum", "chart_line"),
    ("texture.stereo_join", "link"),
    ("texture.stereo_split", "split_vertical"),
    ("texture.stream_out", "radio"),
    ("texture.threshold", "adjustment_threshold"),
    ("texture.tile", "layout_grid"),
    ("texture.transform", "move"),
    ("texture.warp", "perspective_crop"),
    ("texture.xfade", "swap_horizontal"),
    ("track.auto", "wand_sparkles"),
    ("track.cutout", "scissors"),
    ("track.errors", "warning"),
    ("track.face", "scan"),
    ("track.fiducial", "scan_line"),
    ("track.hold", "pin"),
    ("track.lens", "compass"),
    ("track.lens_map", "grid"),
    ("track.mesh", "layout_grid"),
    ("track.overlay", "layers"),
    ("track.pin", "pin"),
    ("track.plane", "perspective_crop"),
    ("track.plate", "image"),
    ("track.prep", "adjustments"),
    ("track.roto", "lasso"),
    ("track.sensor", "gauge"),
    ("track.solve", "compass"),
    ("track.stabilise", "crop"),
    ("voice.breath", "cloud"),
    ("voice.mouth_declick", "bandage"),
];

/// The icon of every node type in `family` that has no icon of its own.
pub fn family_icon(family: Family) -> &'static str {
    match family {
        Family::Audio => "volume",
        Family::Effects => "adjustments",
        Family::Control => "gauge",
        Family::Events => "flag",
        Family::Midi => "keyboard",
        Family::Texture => "image",
        Family::Geometry => "pentagon",
        Family::Splat => "droplet",
        Family::Spectral => "chart_line",
        Family::Track => "target",
        Family::Physics => "circle_filled",
        Family::Foley => "mic",
        Family::Data => "list",
        Family::Ai => "sparkles",
    }
}

/// The icon of node type `kind` in `family`: its own, else its family's; never empty.
pub fn icon_of(kind: &str, family: Family) -> &'static str {
    if let Some((_, icon)) = BY_KIND.iter().find(|(k, _)| *k == kind) {
        return icon;
    }
    // the voice tools sit in other families but share one look
    if kind.starts_with("voice.") {
        return "mic";
    }
    family_icon(family)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_with_an_icon_of_its_own_is_a_registered_type() {
        // a renamed node type would otherwise silently fall back to its family's icon
        for (kind, _) in BY_KIND {
            assert!(crate::def(kind).is_some(), "{kind} is not a node type");
        }
    }
}
