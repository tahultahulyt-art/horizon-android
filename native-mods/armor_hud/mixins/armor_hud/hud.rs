// The HUD: the worn armor with the durability it has left, laid out by the
// runtime and drawn where the config puts it, at its scale. Each icon is the
// stack itself (its enchantment glint too).
// Adapted from Nirokx/horizon-durability-hud (MIT, (c) 2026 Nirokx).
fn armor_hud_hud(
    game: &mut crate::game::Game<'_>,
    batch: &mut horizon_client::hud::HudBatch,
    corners: &mut horizon_client::extras_hud::Corners,
) {
    use crate::game::armor_hud as m;
    use horizon_client::extras::Corner;
    if !game.native_on(m::ID) || !game.native_window() || game.native_player().is_none() {
        return;
    }
    let path = crate::game::Game::native_config_dir().ok().map(|d| d.join(m::CONFIG_FILE));
    let (cfg, notes) = m::with(|s| (s.config(path).clone(), s.take_notes()));
    for note in notes {
        game.native_chat(&note);
    }
    if !cfg.shown || (cfg.hide_when_debug && game.debug) {
        return;
    }
    let game = &*game;
    let items = game.res.items();
    let worn = [m::Slot::Head, m::Slot::Chest, m::Slot::Legs, m::Slot::Feet];
    let stacks: Vec<_> = worn
        .into_iter()
        .zip(game.armor.iter())
        .filter_map(|(slot, stack)| Some((slot, stack.as_ref()?)))
        .collect();
    let pieces: Vec<m::Piece> = stacks
        .iter()
        .map(|&(slot, stack)| m::Piece {
            slot,
            damage: stack.damage,
            // ItemStack.isDamageableItem: none for an unbreakable stack.
            max_damage: if horizon_client::stations::is_damageable(items, stack) {
                items.get(&stack.item).map_or(0, |i| i.max_damage as u32)
            } else {
                0
            },
        })
        .collect();
    let measure = |t: &str| game.native_text_width(t);
    let Some(panel) = m::panel(&cfg, &pieces, &measure) else {
        return;
    };
    let scale = cfg.scale;
    let size = panel.size.map(|v| v * scale);
    let screen = [batch.width, batch.height];
    let at = match cfg.position.corner() {
        Some(i) => {
            let corner = Corner::ALL[i];
            if !game.native_corner_shown(corner) {
                return;
            }
            let (x, y) = corners.place(corner, size[0], size[1]);
            m::clamp([x + cfg.offset[0], y + cfg.offset[1]], size, screen)
        }
        None => m::place(&cfg, size, screen),
    };
    // Drawn unscaled from `at`, then everything since `start` scaled about it.
    let start = batch.vertices.len();
    let draw = |batch: &mut horizon_client::hud::HudBatch, draws: Vec<m::Draw>| {
        for d in draws {
            match d {
                m::Draw::Fill([x, y, w, h], argb) => {
                    game.native_fill(batch, [at[0] + x, at[1] + y, w, h], argb)
                }
                m::Draw::Text(text, [x, y], rgb, shadow) => {
                    game.native_text(batch, &text, [at[0] + x, at[1] + y], rgb, shadow)
                }
            }
        }
    };
    draw(batch, panel.draws);
    for (i, [x, y]) in panel.icons {
        game.draw_item_model(batch, stacks[i].1, at[0] + x, at[1] + y);
    }
    draw(batch, panel.overlay);
    if scale != 1.0 {
        batch.scale_since(start, at[0], at[1], scale, scale);
    }
}
