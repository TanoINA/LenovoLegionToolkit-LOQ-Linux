//! Custom Mode WMI limits, EC fan curve editor, and GPU overclock page.

use super::*;

impl LltApp {
    pub(super) fn draw_custom(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let custom_w = (ui.available_width() - 32.0).max(320.0);

        section_label(ui, "Power & Thermal Limits");
        ui.add_space(4.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(custom_w);
            let any_writable = self.wmi_limits.iter().any(|l| l.writable);
            let uses_legion = self.wmi_limits.iter().any(|l| l.backend == "legion_laptop");
            let limits_subtitle = if uses_legion {
                "legion_laptop WMI3 (BIOS bounds from lenovo-wmi-other) — only modified sliders are written."
            } else if any_writable {
                "lenovo-wmi-other — only modified sliders are written, clamped to BIOS bounds."
            } else {
                "Unavailable: legion_laptop holds Gamezone WMI GUID without ACCESS_METHOD_WMI3 enabled for this model."
            };
            ui.horizontal(|ui| {
                ui.label(text_muted(limits_subtitle, 11.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.wmi_dirty.is_empty() {
                        status_indicator(ui, COLOR_WARN, &format!("{} modified", self.wmi_dirty.len()));
                    }
                });
            });
            ui.add_space(8.0);

            egui::Grid::new("wmi_grid").num_columns(3).min_col_width(140.0).spacing([18.0, 7.0]).show(ui, |ui| {
                for lim in &self.wmi_limits {
                    let val = self.wmi_values.entry(lim.key.to_owned()).or_insert(lim.default_value);
                    let is_dirty = self.wmi_dirty.contains(lim.key);
                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold(lim.label, 12.5, if lim.writable { TEXT_PRIMARY } else { TEXT_MUTED }));
                        ui.label(text_mono(format!("({}–{} {})", lim.min_value, lim.max_value, lim.unit), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    if ui
                        .add_enabled(
                            lim.writable,
                            egui::Slider::new(val, lim.min_value..=lim.max_value).step_by(lim.step as f64).show_value(false),
                        )
                        .changed()
                    {
                        self.wmi_dirty.insert(lim.key.to_owned());
                    }
                    let suffix = if !lim.writable {
                        " (N/A)"
                    } else if is_dirty {
                        " *"
                    } else if lim.current.is_none() {
                        " (default)"
                    } else {
                        ""
                    };
                    let val_col = if !lim.writable {
                        TEXT_MUTED
                    } else if is_dirty {
                        ACCENT
                    } else {
                        TEXT_PRIMARY
                    };
                    ui.label(text_mono(format!("{} {}{}", *val, lim.unit, suffix), 12.0, val_col));
                    ui.end_row();
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(primary_button("Apply Custom Limits"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if self.wmi_dirty.is_empty() {
                        self.run_bg_action(ctx, "Switching to Custom Mode...", || {
                            let (ok, msg) = set_power_mode("custom", false);
                            ActionOutcome {
                                ok,
                                msg: if ok { "Switched to Custom Mode".to_owned() } else { msg },
                                refresh_custom: true,
                                ..ActionOutcome::simple(ok, String::new())
                            }
                        });
                    } else {
                        let payload: BTreeMap<String, i64> = self
                            .wmi_dirty
                            .iter()
                            .filter_map(|k| self.wmi_values.get(k).map(|&v| (k.clone(), v)))
                            .collect();
                        let persist_limits = payload.clone();
                        self.update_settings_on_disk("Saved active custom limits", move |s| {
                            for (k, v) in persist_limits {
                                s.custom_limits_active.insert(k, v);
                            }
                        });
                        self.run_bg_action(ctx, "Applying custom WMI limits...", move || {
                            let (ok, msg) = set_custom_limits(&payload);
                            ActionOutcome {
                                ok,
                                msg,
                                refresh_custom: true,
                                clear_wmi_dirty: ok,
                                ..ActionOutcome::simple(ok, String::new())
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.preset_name).desired_width(136.0).hint_text("Preset name"));
                if ui.button("Save Preset").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let name = self.preset_name.trim().to_owned();
                    if name.is_empty() {
                        self.set_status("Enter a preset name first", false);
                    } else {
                        let vals = self.wmi_values.clone();
                        let key = name.clone();
                        self.update_settings_on_disk(&format!("Saved preset '{name}'"), move |s| {
                            s.custom_presets.insert(key, vals);
                        });
                        self.selected_preset = name;
                    }
                }
                egui::ComboBox::from_id_salt("preset_cb")
                    .width(124.0)
                    .selected_text(if self.selected_preset.is_empty() { "Presets" } else { &self.selected_preset })
                    .show_ui(ui, |ui| {
                        for name in self.settings.custom_presets.keys() {
                            ui.selectable_value(&mut self.selected_preset, name.clone(), name);
                        }
                    });
                if ui.button("Load").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    && let Some(preset) = self.settings.custom_presets.get(&self.selected_preset).cloned()
                {
                    let writable_keys: std::collections::BTreeSet<&str> = self
                        .wmi_limits
                        .iter()
                        .filter(|l| l.writable)
                        .map(|l| l.key)
                        .collect();
                    for (k, v) in preset {
                        if writable_keys.contains(k.as_str()) {
                            self.wmi_values.insert(k.clone(), v);
                            self.wmi_dirty.insert(k);
                        }
                    }
                    self.set_status(format!("Loaded preset '{}' (click Apply to write)", self.selected_preset), true);
                }
                if ui.button("Delete").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    && !self.selected_preset.is_empty()
                    && self.settings.custom_presets.contains_key(&self.selected_preset)
                {
                    let removed = std::mem::take(&mut self.selected_preset);
                    let rm_key = removed.clone();
                    self.update_settings_on_disk(&format!("Deleted preset '{removed}'"), move |s| {
                        s.custom_presets.remove(&rm_key);
                    });
                    self.refresh_custom_page();
                }
            });
        });

        ui.add_space(14.0);
        let fan_max = self.fan_max_rpm.max(1);
        let rpm_cap = if fan_max >= 10_000 { 6000 } else { fan_max };
        section_label(ui, "10-Point Fan Curve");
        ui.add_space(4.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(custom_w);
            ui.label(text_muted(
                format!("legion_hwmon (EC3) — edit in 100 RPM steps (0..{rpm_cap} RPM); saved and re-applied in Custom Mode."),
                11.5,
            ));
            ui.add_space(8.0);

            fan_curve_chart(ui, &self.fan_curve, fan_max);

            ui.add_space(10.0);
            egui::Grid::new("fan_curve_grid").num_columns(5).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(text_semibold("Point", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("CPU (°C)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("GPU (°C)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("Fan 1 (CPU)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("Fan 2 (GPU)", 12.0, TEXT_SECONDARY));
                ui.end_row();

                for pt in &mut self.fan_curve {
                    let mut gpu_t = pt.gpu_temp_c.unwrap_or(pt.temp_c);
                    let mut rpm1 = fan_pwm_to_rpm(pt.fan1_rpm, fan_max);
                    let mut rpm2 = fan_pwm_to_rpm(pt.fan2_rpm, fan_max);
                    ui.label(text_mono(format!("#{:02}", pt.index), 12.0, TEXT_MUTED));
                    if ui.add(egui::DragValue::new(&mut pt.temp_c).range(0..=110).suffix("°C")).changed()
                        && let Some(h) = pt.temp_hyst_c
                        && h > pt.temp_c
                    {
                        pt.temp_hyst_c = Some(if pt.index == 1 { 0 } else { (pt.temp_c - 6).max(0) });
                    }
                    if ui.add(egui::DragValue::new(&mut gpu_t).range(0..=110).suffix("°C")).changed() {
                        pt.gpu_temp_c = Some(gpu_t);
                        if let Some(h) = pt.gpu_temp_hyst_c
                            && h > gpu_t
                        {
                            pt.gpu_temp_hyst_c = Some(if pt.index == 1 { 0 } else { (gpu_t - 6).max(0) });
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::DragValue::new(&mut rpm1).range(0..=rpm_cap).speed(25).suffix(" RPM"))
                            .changed()
                        {
                            let snapped = ((rpm1 + 50) / 100) * 100;
                            pt.fan1_rpm = fan_rpm_to_pwm(snapped, fan_max);
                        }
                        ui.label(text_mono(format!("(PWM {})", pt.fan1_rpm), 10.5, TEXT_MUTED));
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::DragValue::new(&mut rpm2).range(0..=rpm_cap).speed(25).suffix(" RPM"))
                            .changed()
                        {
                            let snapped = ((rpm2 + 50) / 100) * 100;
                            pt.fan2_rpm = fan_rpm_to_pwm(snapped, fan_max);
                        }
                        ui.label(text_mono(format!("(PWM {})", pt.fan2_rpm), 10.5, TEXT_MUTED));
                    });
                    ui.end_row();
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(primary_button("Apply Fan Curve")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let pts = self.fan_curve.clone();
                    let persist_pts = pts.clone();
                    self.update_settings_on_disk("Saved custom fan curve", move |s| {
                        s.custom_fan_curve = persist_pts;
                        s.custom_max_fan = false;
                    });
                    self.run_bg_action(ctx, "Applying fan curve to EC...", move || {
                        let (ok, msg) = set_fan_curve(&pts);
                        ActionOutcome {
                            ok,
                            msg,
                            refresh_custom: true,
                            ..ActionOutcome::simple(ok, String::new())
                        }
                    });
                }
                if ui.button("Reload from EC").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.fan_curve = read_fan_curve(&self.paths);
                    self.set_status("Reloaded fan curve from EC", true);
                }
                egui::ComboBox::from_id_salt("fan_reset_mode")
                    .width(114.0)
                    .selected_text(power_mode_label(&self.fan_reset_mode))
                    .show_ui(ui, |ui| {
                        for m in ["low-power", "balanced", "performance", "custom"] {
                            ui.selectable_value(&mut self.fan_reset_mode, m.to_owned(), power_mode_label(m));
                        }
                    });
                if ui.button("Reset to Defaults").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let target_mode = self.fan_reset_mode.clone();
                    self.update_settings_on_disk("Cleared saved custom fan curve", |s| {
                        s.custom_fan_curve.clear();
                        s.custom_max_fan = false;
                    });
                    self.run_bg_action(ctx, "Resetting fan curve to defaults...", move || {
                        let (ok, msg) = reset_fan_curve_defaults(&target_mode);
                        ActionOutcome {
                            ok,
                            msg,
                            refresh_custom: ok,
                            ..ActionOutcome::simple(ok, String::new())
                        }
                    });
                }
            });
        });

        if self.gpu_oc.supported {
            ui.add_space(14.0);
            section_label(ui, "Discrete GPU Overclock");
            ui.add_space(4.0);
            let mut apply_oc: Option<(bool, i32, i32)> = None;
            panel_frame().show(ui, |ui| {
                ui.set_width(custom_w);
                ui.horizontal(|ui| {
                    ui.label(text_muted("Lenovo BIOS gpu_oc + NVIDIA NVML clock offsets (clamped to hardware limits).", 11.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.gpu_oc.enabled && self.gpu_oc.offsets_live {
                            status_indicator(
                                ui,
                                COLOR_WARN,
                                &format!("Active ({:+} / {:+} MHz)", self.gpu_oc.core_offset_mhz, self.gpu_oc.mem_offset_mhz),
                            );
                        } else if self.gpu_oc.enabled {
                            status_indicator(ui, COLOR_WARN, "Enabled (dGPU sleeping)");
                        } else {
                            status_indicator(ui, TEXT_MUTED, "Stock Clocks");
                        }
                    });
                });
                ui.add_space(8.0);
                egui::Grid::new("gpu_oc_grid").num_columns(3).min_col_width(140.0).spacing([18.0, 7.0]).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold("Core Clock Offset", 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("({GPU_OC_CORE_MIN}..+{GPU_OC_CORE_MAX} MHz)"), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    ui.add(egui::Slider::new(&mut self.gpu_oc_core_mhz, GPU_OC_CORE_MIN..=GPU_OC_CORE_MAX).show_value(false));
                    ui.label(text_mono(format!("{:+} MHz", self.gpu_oc_core_mhz), 12.0, TEXT_PRIMARY));
                    ui.end_row();

                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold("VRAM Clock Offset", 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("({GPU_OC_MEM_MIN}..+{GPU_OC_MEM_MAX} MHz)"), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    ui.add(egui::Slider::new(&mut self.gpu_oc_mem_mhz, GPU_OC_MEM_MIN..=GPU_OC_MEM_MAX).show_value(false));
                    ui.label(text_mono(format!("{:+} MHz", self.gpu_oc_mem_mhz), 12.0, TEXT_PRIMARY));
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Apply GPU OC")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        apply_oc = Some((true, self.gpu_oc_core_mhz, self.gpu_oc_mem_mhz));
                    }
                    if ui.button("Reset 0 MHz").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.gpu_oc_core_mhz = 0;
                        self.gpu_oc_mem_mhz = 0;
                        apply_oc = Some((false, 0, 0));
                    }
                });
            });
            if let Some((en, core, mem)) = apply_oc {
                self.update_settings_on_disk("Saved GPU OC offsets", move |s| {
                    s.gpu_oc_enabled = en;
                    s.gpu_oc_core_mhz = core;
                    s.gpu_oc_mem_mhz = mem;
                });
                self.run_bg_action(ctx, if en { "Applying GPU Overclock..." } else { "Disabling GPU Overclock..." }, move || {
                    let (ok, msg) = set_gpu_oc(en, core, mem);
                    ActionOutcome {
                        ok,
                        msg,
                        refresh_custom: true,
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
        }

        ui.add_space(14.0);
        let mut mf = self.max_fan.unwrap_or(false);
        let mut mf_changed = false;
        let mf_avail = self.max_fan.is_some();
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("fan"),
                "Max Fan (Full Speed)",
                "Run both fans at 100% via WMI3 (switches to Custom Mode for EC 0x5508 safety)",
                50.0,
                |ui| {
                    ui.add_enabled_ui(mf_avail, |ui| {
                        if toggle_switch(ui, &mut mf).changed() {
                            mf_changed = true;
                        }
                    });
                },
            );
        });
        if mf_changed {
            self.update_settings_on_disk("Saved Max Fan preference", move |s| {
                s.custom_max_fan = mf;
            });
            self.run_bg_action(ctx, "Updating Max Fan...", move || {
                let (ok, msg) = set_fan_fullspeed(mf);
                ActionOutcome {
                    ok,
                    msg,
                    refresh_custom: true,
                    ..ActionOutcome::simple(ok, String::new())
                }
            });
        }
    }

}
