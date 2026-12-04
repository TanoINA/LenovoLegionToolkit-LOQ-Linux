//! Actions, automation rules, quick presets, and OSD settings page.

use super::*;

impl LltApp {
    pub(super) fn draw_actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut dirty = false;
        let mut restart_daemon = false;

        let daemon_active = self.daemon_status == "active";
        let daemon_col = if daemon_active { COLOR_SUCCESS } else { COLOR_WARN };
        let daemon_str = format!("Daemon: {}", self.daemon_status);

        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("actions"),
                "Automation",
                "Run AC/battery, refresh rate, and custom rules via llt-loq-daemon",
                320.0,
                |ui| {
                    if toggle_switch(ui, &mut self.settings.automation_enabled).changed() {
                        dirty = true;
                    }
                    ui.add_space(6.0);
                    if ui
                        .button("Restart Daemon")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        restart_daemon = true;
                    }
                    ui.add_space(6.0);
                    status_indicator(ui, daemon_col, &daemon_str);
                },
            );
        });
        if restart_daemon {
            self.run_bg_action(ctx, "Restarting daemon...", || {
                let (ok, msg) = match Command::new("systemctl")
                    .args(["--user", "restart", "llt-loq-daemon.service"])
                    .output()
                {
                    Ok(o) if o.status.success() => (true, "Daemon restarted".to_owned()),
                    Ok(o) => (false, String::from_utf8_lossy(&o.stderr).trim().to_owned()),
                    Err(e) => (false, e.to_string()),
                };
                ActionOutcome {
                    ok,
                    msg,
                    daemon_status_update: Some(query_daemon_status()),
                    ..ActionOutcome::simple(ok, String::new())
                }
            });
        }

        ui.add_space(12.0);
        section_label(ui, "Quick Presets");
        ui.add_space(4.0);

        let mut quick: Option<&'static str> = None;
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.columns(3, |cols| {
            let presets: [(&'static str, &str, &str, &str); 3] = [
                ("battery_saver", "battery", "Battery Saver", "Quiet · 60 Hz · RGB Off"),
                ("balanced", "gauge", "Balanced Daily", "Balance · 144 Hz"),
                ("gaming", "actions", "Gaming Mode", "Performance · 144 Hz · WinLock"),
            ];
            for (idx, (key, icon, title, tags)) in presets.into_iter().enumerate() {
                let cw = (cols[idx].available_width() - 32.0).max(160.0);
                panel_frame().show(&mut cols[idx], |ui| {
                    ui.set_width(cw);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(17.0), egui::Sense::hover());
                        paint_vector_icon(ui.painter(), r, icon, TEXT_SECONDARY);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.5;
                            ui.label(text_semibold(title, 13.0, TEXT_PRIMARY));
                            ui.label(text_muted(tags, 11.0));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Apply")
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                quick = Some(key);
                            }
                        });
                    });
                });
            }
        });
        if let Some(q) = quick {
            self.run_quick_action(q, ctx);
        }

        ui.add_space(14.0);
        let avail_hz = self.available_hz();
        let pm_choices = self.power_choices.clone();
        let cur_auto = self.autostart;
        let mut next_auto: Option<AutostartMode> = None;
        let cur_pm = self.power_mode.clone();

        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            cols[0].spacing_mut().item_spacing.y = 6.0;
            cols[1].spacing_mut().item_spacing.y = 6.0;

            section_label(&mut cols[0], "Power & Display");
            settings_group(&mut cols[0], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "AC Connected",
                    "Target Hz and power mode on charger",
                    205.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_ac_pm")
                            .width(106.0)
                            .selected_text(power_mode_label(&self.settings.ac_power_mode))
                            .show_ui(ui, |ui| {
                                for m in &pm_choices {
                                    if ui.selectable_label(self.settings.ac_power_mode == *m, power_mode_label(m)).clicked() {
                                        self.settings.ac_power_mode.clone_from(m);
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("act_ac_hz")
                            .width(72.0)
                            .selected_text(format!("{} Hz", self.settings.ac_refresh_rate_hz))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(self.settings.ac_refresh_rate_hz == hz, format!("{hz} Hz")).clicked() {
                                        self.settings.ac_refresh_rate_hz = hz;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "On Battery",
                    "Target Hz and power mode when unplugged",
                    205.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_bat_pm")
                            .width(106.0)
                            .selected_text(power_mode_label(&self.settings.battery_power_mode))
                            .show_ui(ui, |ui| {
                                for m in &pm_choices {
                                    if ui.selectable_label(self.settings.battery_power_mode == *m, power_mode_label(m)).clicked() {
                                        self.settings.battery_power_mode.clone_from(m);
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("act_bat_hz")
                            .width(72.0)
                            .selected_text(format!("{} Hz", self.settings.battery_refresh_rate_hz))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(self.settings.battery_refresh_rate_hz == hz, format!("{hz} Hz")).clicked() {
                                        self.settings.battery_refresh_rate_hz = hz;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("display"),
                    "Persistent Refresh Rate",
                    "Re-apply saved Hz after login and sleep/wake",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.persist_refresh_rate).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("gauge"),
                    "Auto-Switch Power Mode",
                    "Apply AC/Battery power profile on plug/unplug",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.auto_power_mode).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("sliders"),
                    "Sync tuned-ppd Power Profile",
                    "Keep Fedora tuned-ppd aligned with Quiet, Balance, and Performance",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.sync_quiet_power_saver).changed() {
                            dirty = true;
                        }
                    },
                );
            });

            section_label(&mut cols[1], "Application & OSD");
            settings_group(&mut cols[1], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("home"),
                    "Run at Startup",
                    "Autostart on KDE login (~/.config/autostart)",
                    178.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_autorun")
                            .width(170.0)
                            .selected_text(cur_auto.label())
                            .show_ui(ui, |ui| {
                                for mode in AutostartMode::ALL {
                                    if ui.selectable_label(cur_auto == mode, mode.label()).clicked() {
                                        next_auto = Some(mode);
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("home"),
                    "Minimize on Close",
                    "Keep tray icon running when closing window",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.minimize_to_tray).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("info"),
                    "On-Screen Notifications",
                    "Wayland overlay for Fn+Q, AC, Hz, and toggles",
                    112.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.notify_power_mode).changed() {
                            dirty = true;
                        }
                        if ui
                            .button("Test")
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            trigger_osd(&OsdNotification::new(
                                OsdKind::from_power_mode(&cur_pm),
                                power_mode_label(&cur_pm),
                                self.settings.osd_position,
                                self.settings.osd_duration_ms,
                            ));
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("display"),
                    "OSD Position & Duration",
                    "Overlay placement and visibility time",
                    198.0,
                    |ui| {
                        let dur_lbl = match self.settings.osd_duration_ms {
                            0..=1500 => "1.2s",
                            1501..=2600 => "2.0s",
                            _ => "3.5s",
                        };
                        egui::ComboBox::from_id_salt("osd_dur")
                            .width(62.0)
                            .selected_text(dur_lbl)
                            .show_ui(ui, |ui| {
                                for (ms, lbl) in [(1200u32, "1.2s"), (2000, "2.0s"), (3500, "3.5s")] {
                                    if ui.selectable_label(self.settings.osd_duration_ms == ms, lbl).clicked() {
                                        self.settings.osd_duration_ms = ms;
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("osd_pos")
                            .width(118.0)
                            .selected_text(self.settings.osd_position.label())
                            .show_ui(ui, |ui| {
                                for pos in OsdPosition::ALL {
                                    if ui.selectable_label(self.settings.osd_position == pos, pos.label()).clicked() {
                                        self.settings.osd_position = pos;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
            });
        });

        if let Some(m) = next_auto {
            match set_autostart_mode(m, None, None, None) {
                Ok(msg) => {
                    self.autostart = m;
                    self.set_status(msg, true);
                }
                Err(e) => self.set_status(e, false),
            }
        }

        ui.add_space(14.0);
        section_label(ui, "Custom Rules");
        ui.add_space(4.0);

        let rules_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(rules_w);
            let trig_labels = [
                "Process Running",
                "Wi-Fi Connected",
                "On AC Power",
                "On Battery",
                "Time Window",
                "Battery <= %",
                "External Display",
                "Lid Closed",
            ];
            let tri_labels = ["—", "On", "Off"];

            // Row 1: Trigger
            ui.horizontal_wrapped(|ui| {
                ui.label(text_semibold("When:", 12.0, TEXT_SECONDARY));
                ui.add(egui::TextEdit::singleline(&mut self.rule_name).desired_width(135.0).hint_text("Rule name"));
                egui::ComboBox::from_id_salt("rule_trig_kind")
                    .width(134.0)
                    .selected_text(trig_labels[self.rule_trigger_kind.min(7) as usize])
                    .show_ui(ui, |ui| {
                        for (i, lbl) in trig_labels.iter().enumerate() {
                            ui.selectable_value(&mut self.rule_trigger_kind, i as u8, *lbl);
                        }
                    });
                match self.rule_trigger_kind {
                    0 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_trigger_val).desired_width(155.0).hint_text("e.g. Cyberpunk2077.exe"));
                    }
                    1 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_trigger_val).desired_width(145.0).hint_text("Wi-Fi SSID"));
                    }
                    4 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_start_hhmm).desired_width(56.0).hint_text("22:00"));
                        ui.label(text_muted("to", 11.5));
                        ui.add(egui::TextEdit::singleline(&mut self.rule_end_hhmm).desired_width(56.0).hint_text("06:00"));
                    }
                    5 => {
                        ui.add(egui::DragValue::new(&mut self.rule_bat_thresh).range(5..=95).suffix("%"));
                    }
                    _ => {}
                }
                ui.checkbox(&mut self.rule_revert, "Revert on exit");
            });

            ui.add_space(6.0);

            // Row 2: Actions + Add
            ui.horizontal_wrapped(|ui| {
                ui.label(text_semibold("Then:", 12.0, TEXT_SECONDARY));
                egui::ComboBox::from_id_salt("rule_pm")
                    .width(96.0)
                    .selected_text(if self.rule_power.is_empty() { "Power: —" } else { power_mode_label(&self.rule_power) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_power, String::new(), "Power: —");
                        for m in &pm_choices {
                            ui.selectable_value(&mut self.rule_power, m.clone(), power_mode_label(m));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_hz")
                    .width(72.0)
                    .selected_text(if self.rule_hz == 0 { "Hz: —".to_owned() } else { format!("{} Hz", self.rule_hz) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_hz, 0, "Hz: —");
                        for &hz in &avail_hz {
                            ui.selectable_value(&mut self.rule_hz, hz, format!("{hz} Hz"));
                        }
                    });
                ui.label(text_muted("Bright:", 11.5));
                ui.add(egui::DragValue::new(&mut self.rule_bright).range(-1..=100).custom_formatter(|v, _| {
                    if v < 0.0 { "—".to_owned() } else { format!("{}%", v as i32) }
                }));
                ui.label(text_muted("RGB:", 11.5));
                ui.add(egui::DragValue::new(&mut self.rule_rgb).range(-1..=9).custom_formatter(|v, _| {
                    if v < 0.0 { "—".to_owned() } else { format!("{}", v as i32) }
                }));
                egui::ComboBox::from_id_salt("rule_rgb_prof")
                    .width(80.0)
                    .selected_text(if self.rule_rgb_prof == 0 { "RGB P: —".to_owned() } else { format!("RGB P{}", self.rule_rgb_prof) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_rgb_prof, 0, "RGB P: —");
                        for p in 1..=6u8 {
                            ui.selectable_value(&mut self.rule_rgb_prof, p, format!("Profile {p}"));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_bat_mode")
                    .width(90.0)
                    .selected_text(match self.rule_bat_mode.as_str() {
                        "conservation" => "Bat: 80%",
                        "normal" => "Bat: Norm",
                        "rapid" => "Bat: Rapid",
                        _ => "Bat: —",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_bat_mode, String::new(), "Bat: —");
                        ui.selectable_value(&mut self.rule_bat_mode, "conservation".to_owned(), "Conservation");
                        ui.selectable_value(&mut self.rule_bat_mode, "normal".to_owned(), "Normal");
                        ui.selectable_value(&mut self.rule_bat_mode, "rapid".to_owned(), "Rapid Charge");
                    });
                egui::ComboBox::from_id_salt("rule_mf")
                    .width(82.0)
                    .selected_text(format!("MaxFan: {}", tri_labels[self.rule_max_fan.min(2) as usize]))
                    .show_ui(ui, |ui| {
                        for (i, l) in tri_labels.iter().enumerate() {
                            ui.selectable_value(&mut self.rule_max_fan, i as u8, format!("MaxFan: {l}"));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_mic")
                    .width(76.0)
                    .selected_text(match self.rule_mic_mute { 1 => "Mic: Mute", 2 => "Mic: On", _ => "Mic: —" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_mic_mute, 0, "Mic: —");
                        ui.selectable_value(&mut self.rule_mic_mute, 1, "Mic: Mute");
                        ui.selectable_value(&mut self.rule_mic_mute, 2, "Mic: On");
                    });
                egui::ComboBox::from_id_salt("rule_spk")
                    .width(78.0)
                    .selected_text(match self.rule_spk_mute { 1 => "Spk: Mute", 2 => "Spk: On", _ => "Spk: —" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_spk_mute, 0, "Spk: —");
                        ui.selectable_value(&mut self.rule_spk_mute, 1, "Spk: Mute");
                        ui.selectable_value(&mut self.rule_spk_mute, 2, "Spk: On");
                    });

                if ui
                    .add(primary_button("Add Rule"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    let parse_hhmm = |s: &str| -> Option<u16> {
                        let (h, m) = s.trim().split_once(':')?;
                        let hh: u16 = h.parse().ok()?;
                        let mm: u16 = m.parse().ok()?;
                        (hh <= 23 && mm <= 59).then_some(hh * 100 + mm)
                    };
                    let trigger_res: Result<RuleTrigger, &str> = match self.rule_trigger_kind {
                        0 => {
                            let v = self.rule_trigger_val.trim();
                            if v.is_empty() { Err("Enter a process name") } else { Ok(RuleTrigger::ProcessRunning(v.to_owned())) }
                        }
                        1 => {
                            let v = self.rule_trigger_val.trim();
                            if v.is_empty() { Err("Enter a Wi-Fi SSID") } else { Ok(RuleTrigger::WifiConnected(v.to_owned())) }
                        }
                        2 => Ok(RuleTrigger::OnAc),
                        3 => Ok(RuleTrigger::OnBattery),
                        4 => match (parse_hhmm(&self.rule_start_hhmm), parse_hhmm(&self.rule_end_hhmm)) {
                            (Some(s), Some(e)) => Ok(RuleTrigger::TimeWindow { start_hhmm: s, end_hhmm: e }),
                            _ => Err("Use HH:MM time format (e.g. 22:00)"),
                        },
                        5 => Ok(RuleTrigger::BatteryBelow(self.rule_bat_thresh)),
                        6 => Ok(RuleTrigger::ExternalDisplayConnected),
                        _ => Ok(RuleTrigger::LidClosed),
                    };
                    let has_action = !self.rule_power.is_empty()
                        || self.rule_hz > 0
                        || self.rule_bright >= 0
                        || self.rule_rgb >= 0
                        || self.rule_rgb_prof > 0
                        || !self.rule_bat_mode.is_empty()
                        || self.rule_max_fan > 0
                        || self.rule_mic_mute > 0
                        || self.rule_spk_mute > 0;
                    match trigger_res {
                        Err(err) => self.set_status(err, false),
                        Ok(_) if !has_action => self.set_status("Pick at least one action", false),
                        Ok(trigger) => {
                            let name = if self.rule_name.trim().is_empty() {
                                trigger.label()
                            } else {
                                self.rule_name.trim().to_owned()
                            };
                            self.settings.rules.push(AutomationRule {
                                name,
                                enabled: true,
                                trigger,
                                power_mode: (!self.rule_power.is_empty()).then(|| self.rule_power.clone()),
                                refresh_rate_hz: (self.rule_hz > 0).then_some(self.rule_hz),
                                brightness_pct: (self.rule_bright >= 0).then_some(self.rule_bright as u8),
                                rgb_brightness: (self.rule_rgb >= 0).then_some(self.rule_rgb as u8),
                                rgb_profile: (self.rule_rgb_prof > 0).then_some(self.rule_rgb_prof),
                                battery_mode: (!self.rule_bat_mode.is_empty()).then(|| self.rule_bat_mode.clone()),
                                max_fan: match self.rule_max_fan { 1 => Some(true), 2 => Some(false), _ => None },
                                mic_muted: match self.rule_mic_mute { 1 => Some(true), 2 => Some(false), _ => None },
                                speaker_muted: match self.rule_spk_mute { 1 => Some(true), 2 => Some(false), _ => None },
                                revert_on_exit: self.rule_revert,
                            });
                            self.rule_name.clear();
                            self.rule_trigger_val.clear();
                            dirty = true;
                        }
                    }
                }
            });

            if !self.settings.rules.is_empty() {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                let mut remove_idx: Option<usize> = None;
                for (i, rule) in self.settings.rules.iter_mut().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    ui.horizontal_wrapped(|ui| {
                        if toggle_switch(ui, &mut rule.enabled).changed() {
                            dirty = true;
                        }
                        ui.label(text_semibold(&rule.name, 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("[{}]", rule.trigger.label()), 11.5, ACCENT));
                        let mut acts = Vec::new();
                        if let Some(ref pm) = rule.power_mode {
                            acts.push(format!("Power={}", power_mode_label(pm)));
                        }
                        if let Some(hz) = rule.refresh_rate_hz {
                            acts.push(format!("{hz}Hz"));
                        }
                        if let Some(br) = rule.brightness_pct {
                            acts.push(format!("Bright={br}%"));
                        }
                        if let Some(rgb) = rule.rgb_brightness {
                            acts.push(format!("RGB={rgb}"));
                        }
                        if let Some(p) = rule.rgb_profile {
                            acts.push(format!("RGB P{p}"));
                        }
                        if let Some(ref bm) = rule.battery_mode {
                            acts.push(format!("Bat={bm}"));
                        }
                        if let Some(mf) = rule.max_fan {
                            acts.push(format!("MaxFan={}", if mf { "On" } else { "Off" }));
                        }
                        if let Some(mm) = rule.mic_muted {
                            acts.push(format!("Mic={}", if mm { "Mute" } else { "On" }));
                        }
                        if let Some(sm) = rule.speaker_muted {
                            acts.push(format!("Spk={}", if sm { "Mute" } else { "On" }));
                        }
                        if rule.revert_on_exit {
                            acts.push("Auto-revert".to_owned());
                        }
                        ui.label(text_muted(acts.join(" · "), 11.5));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Delete")
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                remove_idx = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove_idx {
                    self.settings.rules.remove(i);
                    dirty = true;
                }
            }
        });

        if dirty {
            self.save_settings();
        }
    }

}
