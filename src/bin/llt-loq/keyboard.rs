//! 24-zone Spectrum RGB keyboard control page.

use super::*;

impl LltApp {
    pub(super) fn draw_keyboard(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut apply_bright = false;
        let mut trigger_rgb_off = false;
        let mut next_profile: Option<u8> = None;
        let cur_prof = self.rgb_profile;

        // Unified Brightness + Hardware Profile grouped panel
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("sun"),
                "Brightness",
                "Spectrum backlight intensity (0 = Off, 9 = Max)",
                240.0,
                |ui| {
                    if ui
                        .button("Off")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_rgb_off = true;
                    }
                    ui.label(text_mono(format!("{}/9", self.rgb_brightness), 12.0, TEXT_PRIMARY));
                    ui.spacing_mut().slider_width = 130.0;
                    let resp = ui.add(egui::Slider::new(&mut self.rgb_brightness, 0..=9).show_value(false));
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        apply_bright = true;
                    }
                },
            );
            row_divider(ui, gw);
            setting_row(
                ui,
                gw,
                Some("keyboard"),
                "Hardware Profile",
                "On-board memory slots (Fn+Space)",
                360.0,
                |ui| {
                    let prof_opts = [
                        (1u8, "1", None),
                        (2, "2", None),
                        (3, "3", None),
                        (4, "4", None),
                        (5, "5", None),
                        (6, "6", None),
                    ];
                    if let Some(sel) = segmented_bar(ui, "kb_prof", &prof_opts, cur_prof) {
                        next_profile = Some(sel);
                    }
                },
            );
        });

        if apply_bright {
            if let Some(dev) = self.rgb_dev.clone() {
                let level = self.rgb_brightness;
                self.run_bg_action(ctx, &format!("Setting RGB brightness to {level}..."), move || match set_brightness(&dev, level) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: format!("RGB brightness set to {level}"),
                        rgb_brightness_update: Some(level),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if let Some(p) = next_profile {
            if let Some(dev) = self.rgb_dev.clone() {
                self.run_bg_action(ctx, &format!("Switching RGB profile to {p}..."), move || match set_profile(&dev, p) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: format!("RGB profile switched to {p}"),
                        rgb_profile_update: Some(p),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }

        ui.add_space(12.0);

        // 24-Zone Keyboard Panel
        let mut trigger_reset = false;
        let deck_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(deck_w);
            ui.horizontal(|ui| {
                ui.label(text_semibold("24-Zone Layout", 13.0, TEXT_PRIMARY));
                ui.label(text_muted("Click or drag to select zones", 11.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hid_col = if self.rgb_dev.is_some() { COLOR_SUCCESS } else { COLOR_WARN };
                    status_indicator(ui, hid_col, &self.rgb_status);
                    ui.add_space(8.0);
                    ui.label(text_mono(format!("{}/24 selected", self.rgb_selected.len()), 11.5, TEXT_MUTED));
                });
            });
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                let canvas_w = (deck_w - 122.0).max(260.0);
                ui.allocate_ui(Vec2::new(canvas_w, 210.0), |ui| {
                    rgb_24zone_canvas(ui, &self.rgb_zone_colors, &mut self.rgb_selected, &mut self.rgb_drag_state);
                });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Select All"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.rgb_selected = ZONE_24_KEYCODES.into_iter().collect();
                    }
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Clear"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.rgb_selected.clear();
                    }
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Reset Default"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_reset = true;
                    }
                });
            });
        });
        if trigger_reset {
            if let Some(dev) = self.rgb_dev.clone() {
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, &format!("Resetting RGB profile {prof}..."), move || {
                    match reset_profile_default(&dev, prof) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Reset RGB profile {prof} to default"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }

        ui.add_space(12.0);
        let mut trigger_apply_single = false;
        let mut trigger_apply_stack = false;
        let mut trigger_load_json = false;
        let kb_card_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(kb_card_w);
            ui.horizontal_wrapped(|ui| {
                ui.label(text_muted("Effect:", 12.0));
                egui::ComboBox::from_id_salt("rgb_eff")
                    .width(142.0)
                    .selected_text(self.rgb_effect.label())
                    .show_ui(ui, |ui| {
                        for eff in SpectrumEffectType::ALL {
                            ui.selectable_value(&mut self.rgb_effect, eff, eff.label());
                        }
                    });
                ui.label(text_muted("Speed:", 12.0));
                ui.add(egui::DragValue::new(&mut self.rgb_speed).range(1..=3));

                if matches!(self.rgb_effect, SpectrumEffectType::RainbowWave | SpectrumEffectType::ColorWave) {
                    let dir_lbl = DIRECTIONS
                        .iter()
                        .find_map(|(k, l)| (*k == self.rgb_direction).then_some(*l))
                        .unwrap_or("Left to Right");
                    egui::ComboBox::from_id_salt("rgb_dir")
                        .width(112.0)
                        .selected_text(dir_lbl)
                        .show_ui(ui, |ui| {
                            for (k, l) in DIRECTIONS {
                                ui.selectable_value(&mut self.rgb_direction, k, l);
                            }
                        });
                } else if self.rgb_effect == SpectrumEffectType::SpiralRainbow {
                    let cw_lbl = CLOCKWISE_MODES
                        .iter()
                        .find_map(|(k, l)| (*k == self.rgb_clockwise).then_some(*l))
                        .unwrap_or("Clockwise");
                    egui::ComboBox::from_id_salt("rgb_cw")
                        .width(116.0)
                        .selected_text(cw_lbl)
                        .show_ui(ui, |ui| {
                            for (k, l) in CLOCKWISE_MODES {
                                ui.selectable_value(&mut self.rgb_clockwise, k, l);
                            }
                        });
                }

                ui.label(text_muted("Colors:", 12.0));
                for col in &mut self.rgb_colors {
                    ui.color_edit_button_srgb(col);
                }
                if ui.button("+").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if self.rgb_colors.len() < 4 {
                        let defaults = [[61, 174, 233], [218, 68, 83], [39, 174, 96], [155, 89, 182]];
                        self.rgb_colors.push(defaults[self.rgb_colors.len() % defaults.len()]);
                    } else {
                        self.set_status("Maximum 4 colors per effect", false);
                    }
                }
                if ui.button("-").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && self.rgb_colors.len() > 1 {
                    self.rgb_colors.pop();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Apply Effect"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_apply_single = true;
                    }
                });
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(text_muted("Swatches:", 11.5));
                let swatches: [(&str, [u8; 3]); 8] = [
                    ("Breeze Blue", [61, 174, 233]),
                    ("Royal Blue", [41, 128, 185]),
                    ("Red", [218, 68, 83]),
                    ("Green", [39, 174, 96]),
                    ("Purple", [155, 89, 182]),
                    ("Amber", [246, 116, 0]),
                    ("Warm White", [255, 224, 185]),
                    ("Pure White", [245, 248, 255]),
                ];
                for (name, rgb) in swatches {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                    let resp = resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let stroke = if resp.hovered() {
                        Stroke::new(1.5_f32, TEXT_PRIMARY)
                    } else {
                        Stroke::new(1.0_f32, BORDER_CARD)
                    };
                    ui.painter().rect(r, CornerRadius::same(3), c, stroke, egui::StrokeKind::Inside);
                    if resp.clicked() {
                        if let Some(first) = self.rgb_colors.first_mut() {
                            *first = rgb;
                        } else {
                            self.rgb_colors.push(rgb);
                        }
                    }
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                if ui.button("Add Layer").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if self.rgb_layers.len() < 6 {
                        let layer = self.current_rgb_layer();
                        let label = format!("{} ({}z)", layer.effect_type.label(), layer.keycodes.len());
                        self.rgb_layers.push(layer);
                        self.set_status(format!("Added layer {}: {label}", self.rgb_layers.len()), true);
                    } else {
                        self.set_status("Maximum 6 layers per stack", false);
                    }
                }
                if ui.button("Apply Stack").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    trigger_apply_stack = true;
                }
                if ui.button("Clear Layers").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.rgb_layers.clear();
                    self.set_status("Cleared RGB layers", true);
                }
                if ui.button("Save JSON").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let to_save = if self.rgb_layers.is_empty() {
                        vec![self.current_rgb_layer()]
                    } else {
                        self.rgb_layers.clone()
                    };
                    match save_rgb_profile(self.rgb_profile, &to_save, None) {
                        Ok(p) => self.set_status(format!("Saved RGB profile {} ({})", self.rgb_profile, p.display()), true),
                        Err(e) => self.set_status(e, false),
                    }
                }
                if ui.button("Load JSON").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    trigger_load_json = true;
                }
                let layer_summary = if self.rgb_layers.is_empty() {
                    "Layers: 0".to_owned()
                } else {
                    let parts: Vec<String> = self
                        .rgb_layers
                        .iter()
                        .enumerate()
                        .map(|(i, l)| format!("{}: {} ({}z)", i + 1, l.effect_type.label(), l.keycodes.len()))
                        .collect();
                    format!("Layers ({}): {}", self.rgb_layers.len(), parts.join(", "))
                };
                ui.label(text_muted(layer_summary, 11.5));
            });
        });

        if trigger_apply_single {
            if let Some(dev) = self.rgb_dev.clone() {
                let layer = self.current_rgb_layer();
                let zcount = layer.keycodes.len();
                let eff_lbl = layer.effect_type.label();
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, &format!("Applying {eff_lbl}..."), move || {
                    match apply_effects(&dev, &[layer], Some(prof)) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Applied {eff_lbl} to {zcount} zone(s)"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Run install-system-integration.sh for RGB udev permission", false);
            }
        }
        if trigger_rgb_off {
            if let Some(dev) = self.rgb_dev.clone() {
                self.rgb_brightness = 0;
                self.run_bg_action(ctx, "Turning off RGB...", move || match set_brightness(&dev, 0) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: "RGB brightness set to 0".to_owned(),
                        rgb_brightness_update: Some(0),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if trigger_apply_stack {
            if self.rgb_layers.is_empty() {
                self.set_status("Add at least 1 layer first", false);
            } else if let Some(dev) = self.rgb_dev.clone() {
                let layers = self.rgb_layers.clone();
                let count = layers.len();
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, "Applying RGB layer stack...", move || {
                    match apply_effects(&dev, &layers, Some(prof)) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Applied {count} RGB layer(s)"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if trigger_load_json {
            match load_rgb_profile(self.rgb_profile, None) {
                Ok(layers) if !layers.is_empty() => {
                    if let Some(first) = layers.first() {
                        self.rgb_effect = first.effect_type;
                        self.rgb_speed = first.speed.clamp(1, 3);
                        self.rgb_direction = first.direction;
                        self.rgb_clockwise = first.clockwise;
                        if !first.colors.is_empty() {
                            self.rgb_colors = first.colors.iter().copied().take(4).collect();
                        }
                    }
                    self.rgb_layers = layers.clone();
                    if let Some(dev) = self.rgb_dev.clone() {
                        let prof = self.rgb_profile;
                        self.run_bg_action(ctx, &format!("Applying loaded RGB profile {prof}..."), move || {
                            match apply_effects(&dev, &layers, Some(prof)) {
                                Ok(()) => ActionOutcome {
                                    ok: true,
                                    msg: format!("Loaded & applied RGB profile {prof}"),
                                    rgb_zones_update: get_zone_states(&dev).ok(),
                                    ..ActionOutcome::simple(true, String::new())
                                },
                                Err(e) => ActionOutcome::simple(false, e),
                            }
                        });
                    } else {
                        self.set_status(format!("Loaded {} layer(s) into stack", self.rgb_layers.len()), true);
                    }
                }
                Ok(_) => self.set_status("Saved RGB profile is empty", false),
                Err(e) => self.set_status(e, false),
            }
        }
    }

}
