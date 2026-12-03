//! Dashboard telemetry, Battery details, About, and dGPU process modal views.

use super::*;

impl LltApp {
    pub(super) fn draw_dashboard(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // 1. Clean 4-column hardware telemetry strip (calm Breeze panels, zero rainbow badges)
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.columns(4, |cols| {
            // CPU
            let cw0 = (cols[0].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[0], |ui| {
                ui.set_width(cw0);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("CPU", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let short_cpu = self.metrics.cpu_model.replace("Intel Core ", "");
                        ui.label(text_muted(short_cpu, 10.5));
                    });
                });
                ui.add_space(4.0);
                let cpu_t = self.metrics.cpu_temp_c;
                let cpu_col = cpu_t.map_or(TEXT_MUTED, thermal_color);
                let temp_hero = cpu_t.map_or_else(|| "—".to_owned(), |v| format!("{v:.0}°C"));
                let util_s = self.metrics.cpu_util_percent.map_or_else(|| "—".to_owned(), |v| format!("{v}%"));
                ui.horizontal(|ui| {
                    ui.label(text_mono(&temp_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&util_s, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, (cpu_t.unwrap_or(0.0) / 100.0) as f32, cpu_col, 3.0);
                ui.add_space(7.0);
                let clk = self.metrics.cpu_clock_ghz.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} GHz"));
                let avg_clk = self.metrics.cpu_avg_clock_ghz.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} GHz"));
                let fan = self.metrics.fan1_rpm.map_or_else(|| "—".to_owned(), |v| format!("{v} RPM"));
                telemetry_kv(ui, "Clock", &clk);
                telemetry_kv(ui, "Avg Clock", &avg_clk);
                telemetry_kv(ui, "Fan", &fan);
            });

            // GPU
            let cw1 = (cols[1].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[1], |ui| {
                ui.set_width(cw1);
                ui.set_min_height(142.0);
                let short_gpu = self.gpu.name.replace("NVIDIA ", "").replace("GeForce ", "").replace(" Laptop GPU", "");
                ui.horizontal(|ui| {
                    ui.label(text_semibold("GPU", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_muted(short_gpu, 10.5));
                    });
                });
                ui.add_space(4.0);
                let (hero_txt, sub_txt, bar_frac, bar_col, util_s, vram_s) = match self.gpu.state {
                    GpuState::Active => {
                        let u = self.gpu.util_percent.unwrap_or(0);
                        let t = self.gpu.temp_c.unwrap_or(0);
                        let tcol = thermal_color(f64::from(t));
                        let pow = self.gpu.power_w.map_or_else(|| "—".to_owned(), |w| format!("{w:.1}W"));
                        let c = self.gpu.clock_mhz.unwrap_or(0);
                        let vs = match (self.gpu.vram_used_mb, self.gpu.vram_total_mb) {
                            (Some(used), Some(tot)) if tot > 0 && used < 1024 => {
                                format!("{used} MiB / {:.1} GiB", f64::from(tot) / 1024.0)
                            }
                            (Some(used), Some(tot)) if tot > 0 => {
                                format!("{:.1} / {:.1} GiB", f64::from(used) / 1024.0, f64::from(tot) / 1024.0)
                            }
                            _ => "—".to_owned(),
                        };
                        (
                            format!("{t}°C"),
                            format!("{} · {c} MHz · {pow}", self.gpu.pstate),
                            t as f32 / 100.0,
                            tcol,
                            format!("{u}%"),
                            vs,
                        )
                    }
                    GpuState::Sleeping => (
                        "D3cold".to_owned(),
                        "0 W".to_owned(),
                        0.0,
                        COLOR_SUCCESS,
                        "0%".to_owned(),
                        "—".to_owned(),
                    ),
                    GpuState::Unavailable => (
                        "—".to_owned(),
                        "Unavailable".to_owned(),
                        0.0,
                        TEXT_MUTED,
                        "—".to_owned(),
                        "—".to_owned(),
                    ),
                };
                ui.horizontal(|ui| {
                    ui.label(text_mono(&hero_txt, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&sub_txt, 10.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, bar_frac, bar_col, 3.0);
                ui.add_space(7.0);
                telemetry_kv(ui, "Load", &util_s);
                telemetry_kv(ui, "VRAM", &vram_s);
                let gfan = self.metrics.fan2_rpm.map_or_else(|| "—".to_owned(), |v| format!("{v} RPM"));
                telemetry_kv(ui, "Fan", &gfan);
            });

            // Battery & PCH
            let cw2 = (cols[2].available_width() - 32.0).max(160.0);
            let bat_pct = self.battery.percent.unwrap_or(0);
            let bat_col = battery_color(bat_pct, self.battery.ac_online);
            panel_frame().show(&mut cols[2], |ui| {
                ui.set_width(cw2);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("Power", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_muted(if self.battery.ac_online { "AC" } else { "Battery" }, 10.5));
                    });
                });
                ui.add_space(4.0);
                let pct_hero = self.battery.percent.map_or_else(|| "—".to_owned(), |v| format!("{v}%"));
                let watt_s = self.battery.power_w.map_or_else(|| "0.0 W".to_owned(), |w| fmt_watts(w, 1));
                ui.horizontal(|ui| {
                    ui.label(text_mono(&pct_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&watt_s, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, bat_pct as f32 / 100.0, bat_col, 3.0);
                ui.add_space(7.0);
                let charge_lbl = match self.battery.mode() {
                    "conservation" => "80% Limit",
                    "rapid" => "Rapid Charge",
                    _ => "Normal",
                };
                telemetry_kv(ui, "Status", &self.battery.status);
                telemetry_kv(ui, "Charge", charge_lbl);
                let board = self.metrics.pch_temp_c.map_or_else(|| "—".to_owned(), |v| format!("{v:.0}°C"));
                telemetry_kv(ui, "Board", &board);
            });

            // Memory & Storage
            let cw3 = (cols[3].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[3], |ui| {
                ui.set_width(cw3);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("Memory & Disk", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let tot = self.metrics.ram_total_gb.map_or_else(|| "—".to_owned(), |t| format!("{t:.1} GiB"));
                        ui.label(text_muted(tot, 10.5));
                    });
                });
                ui.add_space(4.0);
                let (ram_hero, ram_pct, ram_f) = match (self.metrics.ram_used_gb, self.metrics.ram_total_gb) {
                    (Some(u), Some(t)) if t > 0.0 => (
                        format!("{u:.1} GiB"),
                        format!("{:.0}%", (u / t) * 100.0),
                        (u / t) as f32,
                    ),
                    _ => ("—".to_owned(), String::new(), 0.0),
                };
                ui.horizontal(|ui| {
                    ui.label(text_mono(&ram_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&ram_pct, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, ram_f, if ram_f > 0.85 { COLOR_WARN } else { ACCENT }, 3.0);
                ui.add_space(7.0);
                let rt = self.metrics.ram_temp_c.map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                let d1 = self.metrics.disk_temps_c.first().map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                let d2 = self.metrics.disk_temps_c.get(1).map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                telemetry_kv(ui, "RAM Temp", &rt);
                telemetry_kv(ui, "NVMe 1", &d1);
                telemetry_kv(ui, "NVMe 2", &d2);
            });
        });

        ui.add_space(12.0);

        // 2. Power Mode single-row grouped panel
        let mut next_pm: Option<String> = None;
        let mut open_custom = false;
        let pm_choices = self.power_choices.clone();
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("gauge"),
                "Power Mode",
                "Hardware thermal profile synced with Fn+Q",
                560.0,
                |ui| {
                    if ui
                        .button("Custom...")
                        .on_hover_text("Configure BIOS power limits and EC fan curve")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        open_custom = true;
                    }
                    ui.add_space(4.0);
                    let opts: Vec<(usize, &str, Option<Color32>)> = pm_choices
                        .iter()
                        .enumerate()
                        .map(|(idx, m)| (idx, power_mode_label(m), Some(power_mode_color(m))))
                        .collect();
                    let cur_idx = pm_choices.iter().position(|m| *m == self.power_mode).unwrap_or(0);
                    if let Some(sel) = segmented_bar(ui, "dash_pm", &opts, cur_idx)
                        && let Some(chosen) = pm_choices.get(sel)
                    {
                        next_pm = Some(chosen.clone());
                    }
                },
            );
        });
        if let Some(m) = next_pm {
            let sync_quiet = self.settings.sync_quiet_power_saver;
            self.run_bg_action(ctx, &format!("Switching to {} mode...", power_mode_label(&m)), move || {
                let (ok, msg) = set_power_mode(&m, sync_quiet);
                ActionOutcome::simple(ok, msg)
            });
        }
        if open_custom {
            self.page = Page::Custom;
            self.refresh_custom_page();
        }

        ui.add_space(12.0);
        let avail_hz = self.available_hz();

        // 3. Clean 2-column native hairline-divided setting groups
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            cols[0].spacing_mut().item_spacing.y = 6.0;
            cols[1].spacing_mut().item_spacing.y = 6.0;

            // Left Column: Battery + Input & Privacy
            section_label(&mut cols[0], "Battery");
            let cur_bat_mode = self.battery.mode();
            let mut next_bat: Option<&'static str> = None;
            let bat_opts = [
                ("conservation", "80% Limit", None),
                ("normal", "Normal", None),
                ("rapid", "Rapid", None),
            ];
            settings_group(&mut cols[0], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "Charging Mode",
                    "Conservation caps charge at 80%",
                    220.0,
                    |ui| {
                        if let Some(sel) = segmented_bar(ui, "dash_bat", &bat_opts, cur_bat_mode) {
                            next_bat = Some(sel);
                        }
                    },
                );
            });
            if let Some(b) = next_bat {
                self.run_bg_action(ctx, "Applying battery mode...", move || {
                    let (ok, msg) = set_battery_mode(b);
                    ActionOutcome::simple(ok, msg)
                });
            }

            cols[0].add_space(6.0);
            section_label(&mut cols[0], "Input & Privacy");

            let mut toggle_action: Option<(&'static str, &'static str, bool)> = None;
            let mut fts_action: Option<bool> = None;
            let mut mic_action: Option<bool> = None;
            let toggle_defs = [
                ("fn_lock", "lock", "Fn Lock", "Use F1–F12 media keys without holding Fn", self.toggles.fn_lock),
                ("touchpad", "touchpad", "Touchpad", "Built-in touchpad hardware switch", self.toggles.touchpad),
                ("winkey", "winkey", "Win Key", "Allow Super/Windows key input", self.toggles.winkey),
                ("camera_power", "camera", "Camera Power", "Integrated webcam power switch", self.toggles.camera_power),
            ];
            let flip_val = self.flip_to_start;
            let mic_muted_val = self.mic_muted;

            settings_group(&mut cols[0], |ui, gw| {
                for (idx, (key, icon, title, sub, val_opt)) in toggle_defs.into_iter().enumerate() {
                    if idx > 0 {
                        row_divider(ui, gw);
                    }
                    let mut checked = val_opt.unwrap_or(false);
                    setting_row(ui, gw, Some(icon), title, sub, 50.0, |ui| {
                        ui.add_enabled_ui(val_opt.is_some(), |ui| {
                            if toggle_switch(ui, &mut checked).changed() {
                                toggle_action = Some((key, title, checked));
                            }
                        });
                    });
                }

                if let Some(mut fts) = flip_val {
                    row_divider(ui, gw);
                    setting_row(
                        ui,
                        gw,
                        Some("power"),
                        "Flip to Start",
                        "Power on automatically when opening the lid",
                        50.0,
                        |ui| {
                            if toggle_switch(ui, &mut fts).changed() {
                                fts_action = Some(fts);
                            }
                        },
                    );
                }

                row_divider(ui, gw);
                let mut mic_on = mic_muted_val.is_some_and(|m| !m);
                setting_row(
                    ui,
                    gw,
                    Some("mic"),
                    "Microphone",
                    "Default PipeWire input",
                    50.0,
                    |ui| {
                        ui.add_enabled_ui(mic_muted_val.is_some(), |ui| {
                            if toggle_switch(ui, &mut mic_on).changed() {
                                mic_action = Some(mic_on);
                            }
                        });
                    },
                );
            });

            if let Some((key, title, checked)) = toggle_action {
                self.run_bg_action(ctx, &format!("Updating {title}..."), move || {
                    let (ok, msg) = set_toggle(key, checked);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if let Some(fts) = fts_action {
                self.run_bg_action(ctx, "Updating Flip to Start...", move || {
                    let (ok, msg) = set_flip_to_start(fts);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if let Some(mic_on) = mic_action {
                self.run_bg_action(ctx, "Updating microphone...", move || {
                    let (ok, msg) = set_mic_muted(!mic_on);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }

            // Right Column: Graphics + Display & Audio
            section_label(&mut cols[1], "Graphics");

            let mut next_gm: Option<&'static str> = None;
            let mut trigger_kill = false;
            let mut trigger_igpu = false;
            let mut trigger_info = false;
            let gpu_active = self.gpu.state == GpuState::Active;
            let (dot_col, dot_txt, gpu_sub) = match self.gpu.state {
                GpuState::Active => {
                    let cnt = self.gpu.process_entries.len();
                    let sub = if cnt == 0 {
                        "Idle (0 active apps)".to_owned()
                    } else {
                        let names: Vec<&str> = self.gpu.process_entries.iter().take(2).map(|p| p.name.as_str()).collect();
                        format!("{cnt} app(s): {}", names.join(", "))
                    };
                    (COLOR_SUCCESS, format!("Active ({})", self.gpu.pstate), sub)
                }
                GpuState::Sleeping => (COLOR_SUCCESS, "D3cold".to_owned(), "Powered off at 0 W".to_owned()),
                GpuState::Unavailable => (TEXT_MUTED, "Unavailable".to_owned(), "nvidia-smi unavailable".to_owned()),
            };
            let cur_gm = self.gpu_working_mode.clone();

            settings_group(&mut cols[1], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("gpu"),
                    "GPU Working Mode",
                    "MUX switch profile (requires reboot)",
                    155.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("dash_gm")
                            .width(146.0)
                            .selected_text(gpu_mode_label(&cur_gm))
                            .show_ui(ui, |ui| {
                                for (k, lbl) in GPU_WORKING_MODES {
                                    if ui.selectable_label(cur_gm == k, lbl).clicked() {
                                        next_gm = Some(k);
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(ui, gw, Some("chip"), "Discrete GPU", &gpu_sub, 250.0, |ui| {
                    ui.menu_button("Deactivate", |ui| {
                        if ui.add_enabled(gpu_active, egui::Button::new("Kill dGPU User Apps")).clicked() {
                            trigger_kill = true;
                            ui.close_menu();
                        }
                        if ui.button("Processes & RTD3 Info...").clicked() {
                            trigger_info = true;
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Disable dGPU (Hybrid-iGPU Only, Reboot)").clicked() {
                            trigger_igpu = true;
                            ui.close_menu();
                        }
                    });
                    if ui
                        .button("Details")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_info = true;
                    }
                    ui.add_space(4.0);
                    status_indicator(ui, dot_col, &dot_txt);
                });
            });

            if let Some(gm) = next_gm {
                self.run_bg_action(ctx, "Applying GPU working mode...", move || {
                    let (ok, msg) = set_gpu_working_mode(gm);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_kill {
                let paths = self.paths.clone();
                self.run_bg_action(ctx, "Stopping user apps on dGPU...", move || {
                    let (ok, msg) = kill_dgpu_processes(&paths);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_igpu {
                self.run_bg_action(ctx, "Switching to Hybrid-iGPU Only...", || {
                    let (ok, msg) = set_gpu_working_mode("hybrid-igpu");
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_info {
                self.show_dgpu_modal = true;
                self.refresh_telemetry(ctx, true);
            }

            cols[1].add_space(6.0);
            section_label(&mut cols[1], "Display & Audio");

            let disp_sub = match self.display.as_ref().and_then(|d| d.current_mode.as_ref().map(|m| (d, m))) {
                Some((d, m)) => format!("{}: {}×{} @ {} Hz", d.output_name, m.width, m.height, m.rounded_hz()),
                None => "Internal panel refresh rate".to_owned(),
            };
            let cur_hz = self
                .display
                .as_ref()
                .and_then(|d| d.current_mode.as_ref())
                .map_or(144, DisplayMode::rounded_hz);
            let cur_res = self
                .display
                .as_ref()
                .and_then(|d| d.current_mode.as_ref())
                .map_or((1920, 1080), |m| (m.width, m.height));
            let res_list = self
                .display
                .as_ref()
                .map(DisplayInfo::unique_resolutions)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![(1920, 1080), (1600, 900), (1280, 720)]);
            let cur_scale = self.display.as_ref().map_or(1.0, |d| d.scale);

            let mut next_hz: Option<u32> = None;
            let mut next_res: Option<(u32, u32)> = None;
            let mut next_scale: Option<f64> = None;
            let mut br_val = self.brightness_pct;
            let mut apply_br = false;
            let mut dragging_br = false;
            let spk_muted_opt = self.speaker_muted;
            let mut spk_on = spk_muted_opt.is_some_and(|m| !m);
            let mut spk_vol = self.speaker_vol.unwrap_or(50);
            let mut spk_mute_changed = false;
            let mut spk_vol_changed = false;
            let mut dpms_clicked = false;

            settings_group(&mut cols[1], |ui, gw| {
                setting_row(ui, gw, Some("display"), "Refresh Rate", &disp_sub, 165.0, |ui| {
                    if avail_hz.len() <= 3 {
                        let labels: Vec<String> = avail_hz.iter().map(|hz| format!("{hz} Hz")).collect();
                        let opts: Vec<(u32, &str, Option<Color32>)> = avail_hz
                            .iter()
                            .zip(labels.iter())
                            .map(|(&hz, s)| (hz, s.as_str(), None))
                            .collect();
                        if let Some(sel) = segmented_bar(ui, "dash_hz", &opts, cur_hz) {
                            next_hz = Some(sel);
                        }
                    } else {
                        egui::ComboBox::from_id_salt("dash_hz")
                            .width(116.0)
                            .selected_text(format!("{cur_hz} Hz"))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(cur_hz == hz, format!("{hz} Hz")).clicked() {
                                        next_hz = Some(hz);
                                    }
                                }
                            });
                    }
                });

                row_divider(ui, gw);
                setting_row(ui, gw, Some("display"), "Resolution & Scale", "KDE Wayland panel mode", 190.0, |ui| {
                    egui::ComboBox::from_id_salt("dash_scale")
                        .width(68.0)
                        .selected_text(format!("{}%", (cur_scale * 100.0).round() as u32))
                        .show_ui(ui, |ui| {
                            for sc in [1.0, 1.25, 1.5, 1.75, 2.0] {
                                if ui.selectable_label((cur_scale - sc).abs() < 0.05, format!("{}%", (sc * 100.0) as u32)).clicked() {
                                    next_scale = Some(sc);
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt("dash_res")
                        .width(104.0)
                        .selected_text(format!("{}x{}", cur_res.0, cur_res.1))
                        .show_ui(ui, |ui| {
                            for &(w, h) in &res_list {
                                if ui.selectable_label(cur_res == (w, h), format!("{w}x{h}")).clicked() {
                                    next_res = Some((w, h));
                                }
                            }
                        });
                });

                if let Some(ref mut br) = br_val {
                    row_divider(ui, gw);
                    setting_row(ui, gw, Some("sun"), "Brightness", "Internal panel backlight", 185.0, |ui| {
                        ui.label(text_mono(format!("{br:>3}%"), 12.0, TEXT_PRIMARY));
                        ui.spacing_mut().slider_width = 120.0;
                        let resp = ui.add(egui::Slider::new(br, 5..=100).show_value(false));
                        dragging_br = resp.dragged();
                        if resp.drag_stopped() || (resp.changed() && !dragging_br) {
                            apply_br = true;
                        }
                    });
                }

                row_divider(ui, gw);
                setting_row(ui, gw, Some("speaker"), "Speaker", "Default PipeWire output", 215.0, |ui| {
                    ui.add_enabled_ui(spk_muted_opt.is_some(), |ui| {
                        if toggle_switch(ui, &mut spk_on).changed() {
                            spk_mute_changed = true;
                        }
                        ui.label(text_mono(format!("{spk_vol:>3}%"), 12.0, TEXT_PRIMARY));
                        ui.spacing_mut().slider_width = 96.0;
                        let resp = ui.add(egui::Slider::new(&mut spk_vol, 0..=100).show_value(false));
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            spk_vol_changed = true;
                        }
                    });
                });

                row_divider(ui, gw);
                setting_row(ui, gw, Some("power"), "Turn Off Display", "Sleep screen via DPMS", 96.0, |ui| {
                    if ui
                        .button("Turn Off")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        dpms_clicked = true;
                    }
                });
            });

            if let Some(hz) = next_hz {
                self.apply_hz(hz, ctx);
            }
            if let Some((w, h)) = next_res {
                self.run_bg_action(ctx, &format!("Switching resolution to {w}x{h}..."), move || {
                    let (ok, msg) = set_resolution(w, h);
                    ActionOutcome {
                        ok,
                        msg,
                        display_update: Some(read_display_info()),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if let Some(sc) = next_scale {
                self.run_bg_action(ctx, "Applying display scale...", move || {
                    let (ok, msg) = set_display_scale(sc);
                    ActionOutcome {
                        ok,
                        msg,
                        display_update: Some(read_display_info()),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if let Some(br) = br_val {
                self.brightness_dragging = dragging_br;
                self.brightness_pct = Some(br);
                if apply_br {
                    self.run_bg_action(ctx, &format!("Setting brightness to {br}%..."), move || {
                        let (ok, msg) = set_brightness_percent(br);
                        ActionOutcome::simple(ok, msg)
                    });
                }
            }
            if self.speaker_vol.is_some() {
                self.speaker_vol = Some(spk_vol);
            }
            if spk_mute_changed {
                self.run_bg_action(ctx, "Updating speaker mute...", move || {
                    let (ok, msg) = set_speaker_muted(!spk_on);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if spk_vol_changed {
                self.run_bg_action(ctx, &format!("Setting speaker volume to {spk_vol}%..."), move || {
                    let (ok, msg) = set_speaker_volume(spk_vol);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if dpms_clicked {
                self.run_bg_action(ctx, "Turning off display...", || {
                    let (ok, msg) = turn_off_screen();
                    ActionOutcome::simple(ok, msg)
                });
            }
        });
    }

    pub(super) fn draw_battery(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let pct_val = self.battery.percent.unwrap_or(0);
        let bat_col = battery_color(pct_val, self.battery.ac_online);
        let pct = self.battery.percent.map_or_else(|| "—%".to_owned(), |v| format!("{v}%"));
        let rate = self.battery.power_w.map_or_else(|| "0.00 W".into(), |w| fmt_watts(w, 2));
        let cur_bat_mode = self.battery.mode();
        let mut next_bat: Option<&'static str> = None;

        let summary_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(summary_w);
            ui.horizontal(|ui| {
                ui.label(text_mono(&pct, 34.0, TEXT_PRIMARY));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(3.0);
                    let st_lbl = format!(
                        "{} · {}",
                        if self.battery.ac_online { "AC Connected" } else { "On Battery" },
                        self.battery.status
                    );
                    status_indicator(ui, bat_col, &st_lbl);
                    ui.label(text_mono(format!("Rate: {rate}"), 12.0, TEXT_MUTED));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let bat_opts = [
                        ("conservation", "Conservation (80%)", None),
                        ("normal", "Normal", None),
                        ("rapid", "Rapid Charge", None),
                    ];
                    if let Some(sel) = segmented_bar(ui, "bat_mode", &bat_opts, cur_bat_mode) {
                        next_bat = Some(sel);
                    }
                });
            });
            ui.add_space(8.0);
            progress_bar(ui, pct_val as f32 / 100.0, bat_col, 6.0);
        });
        if let Some(b) = next_bat {
            self.run_bg_action(ctx, "Applying battery mode...", move || {
                let (ok, msg) = set_battery_mode(b);
                ActionOutcome::simple(ok, msg)
            });
        }

        ui.add_space(14.0);
        section_label(ui, "Details");
        ui.add_space(4.0);

        let minmax = match (self.min_bat_w, self.max_bat_w) {
            (Some(mn), Some(mx)) => format!("{} / {}", fmt_watts(mn, 2), fmt_watts(mx, 2)),
            _ => "0.00 W / 0.00 W".to_owned(),
        };
        let cur_wh = self.battery.energy_now_wh.map_or_else(|| "—".into(), |v| format!("{v:.2} Wh"));
        let full_wh = self.battery.energy_full_wh.map_or_else(|| "—".into(), |v| format!("{v:.2} Wh"));
        let design = match (self.battery.energy_design_wh, self.battery.health_percent) {
            (Some(d), Some(h)) => format!("{d:.2} Wh ({h:.1}%)"),
            _ => "—".to_owned(),
        };
        let cycles = match (self.battery.cycle_count, self.battery.voltage_v) {
            (Some(c), Some(v)) => format!("{c} cycles · {v:.2} V"),
            _ => "—".to_owned(),
        };
        let on_bat = match self.on_battery_since {
            Some(since) => {
                let mins = since.elapsed().as_secs() / 60;
                format!("{}h {}m", mins / 60, mins % 60)
            }
            None => "On AC Power".to_owned(),
        };
        let mode_lbl = match cur_bat_mode {
            "conservation" => "Conservation (80% cap)",
            "rapid" => "Rapid Charge",
            _ => "Normal (100%)",
        };

        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            settings_group(&mut cols[0], |ui, gw| {
                kv_group_row(ui, gw, "Charge / Discharge Rate", "Live battery power flow", &rate);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Current Capacity", "Remaining energy stored", &cur_wh);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Design Capacity & Health", "Factory rating and health", &design);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "On Battery Duration", "Elapsed since AC unplugged", &on_bat);
            });
            settings_group(&mut cols[1], |ui, gw| {
                kv_group_row(ui, gw, "Session Min / Max Rate", "Observed power range", &minmax);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Full Charge Capacity", "Measured full pack capacity", &full_wh);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Cycle Count & Voltage", "Total cycles and pack voltage", &cycles);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Charging Mode", "Hardware EC battery profile", mode_lbl);
            });
        });
    }


    pub(super) fn draw_about(&self, ui: &mut egui::Ui) {
        let hero_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(hero_w);
            ui.horizontal(|ui| {
                if let Some(ref tex) = self.logo_tex {
                    ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(46.0)));
                    ui.add_space(10.0);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(text_semibold("Lenovo Legion Toolkit (LOQ)", 17.0, TEXT_PRIMARY));
                    ui.label(text_mono(format!("Version {VERSION}-loq · GPL-3.0 · Rust / egui"), 11.5, TEXT_MUTED));
                });
            });
        });

        ui.add_space(14.0);
        section_label(ui, "System Information");
        ui.add_space(4.0);

        let dev_str = format!("{} ({})", self.machine.model, self.machine.product_name);
        settings_group(ui, |ui, gw| {
            kv_group_row(ui, gw, "Device", "Detected Lenovo chassis and DMI model", &dev_str);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "BIOS", "System UEFI firmware revision", &self.machine.bios);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Kernel", "Running Linux kernel release", &self.machine.kernel);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "legion_laptop", "LenovoLegionLinux DKMS kernel driver", &self.machine.legion_module);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Daemon", "systemd user service llt-loq-daemon.service", &self.daemon_status);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Keyboard HID", "ITE 8295 / 048d:c693 hidraw interface", &self.rgb_status);
        });
    }

    pub(super) fn draw_dgpu_modal(&mut self, ctx: &egui::Context) {
        if !self.show_dgpu_modal {
            return;
        }
        let mut open = self.show_dgpu_modal;
        let mut do_kill = false;
        let mut do_igpu = false;

        egui::Window::new("Discrete GPU Status & Processes")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([540.0, 350.0])
            .show(ctx, |ui| {
                let (dot_col, state_txt) = match self.gpu.state {
                    GpuState::Active => (
                        COLOR_SUCCESS,
                        format!(
                            "Active ({}) · {:.1} W · {}°C",
                            self.gpu.pstate,
                            self.gpu.power_w.unwrap_or(0.0),
                            self.gpu.temp_c.unwrap_or(0)
                        ),
                    ),
                    GpuState::Sleeping => (COLOR_SUCCESS, "Powered Off (D3cold, 0 W)".to_owned()),
                    GpuState::Unavailable => (TEXT_MUTED, "Unavailable".to_owned()),
                };
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(text_semibold(&self.gpu.name, 14.0, TEXT_PRIMARY));
                        ui.label(text_muted(format!("Runtime D3 (RTD3): {}", self.gpu.rtd3_status), 11.5));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        status_indicator(ui, dot_col, &state_txt);
                    });
                });
                ui.add_space(8.0);

                egui::Frame::new()
                    .fill(BG_INPUT)
                    .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(155.0).show(ui, |ui| {
                            if self.gpu.process_entries.is_empty() {
                                ui.label(text_muted("No active processes holding the discrete GPU.", 12.0));
                            } else {
                                egui::Grid::new("dgpu_proc_grid").num_columns(4).spacing([16.0, 5.0]).striped(true).show(ui, |ui| {
                                    ui.label(text_semibold("PID", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("Process", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("VRAM", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("Protection", 11.5, TEXT_SECONDARY));
                                    ui.end_row();

                                    for p in &self.gpu.process_entries {
                                        ui.label(text_mono(p.pid.to_string(), 11.5, TEXT_MUTED));
                                        ui.label(text_semibold(&p.name, 11.5, TEXT_PRIMARY));
                                        ui.label(text_mono(p.memory_mb.map_or_else(|| "—".to_owned(), |m| format!("{m} MiB")), 11.5, TEXT_PRIMARY));
                                        ui.label(text_muted(if p.protected { "Protected (session)" } else { "User app (killable)" }, 11.5));
                                        ui.end_row();
                                    }
                                });
                            }
                        });
                    });

                ui.add_space(6.0);
                ui.label(text_muted(
                    "Protected session processes (kwin_wayland, Xwayland, plasmashell) are never killed. Use Hybrid-iGPU Only + reboot for 0 W dGPU.",
                    11.0,
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.gpu.state == GpuState::Active, primary_button("Kill User Apps"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        do_kill = true;
                    }
                    if ui.button("Switch to Hybrid-iGPU Only").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        do_igpu = true;
                    }
                });
            });

        self.show_dgpu_modal = open;
        if do_kill {
            let paths = self.paths.clone();
            self.show_dgpu_modal = false;
            // Pause GPU polling briefly so NVIDIA runtime PM can suspend to D3cold after apps exit.
            self.gpu_next_poll = Instant::now() + Duration::from_secs(12);
            self.run_bg_action(ctx, "Stopping user apps on dGPU...", move || {
                let (ok, msg) = kill_dgpu_processes(&paths);
                ActionOutcome::simple(ok, msg)
            });
        }
        if do_igpu {
            self.show_dgpu_modal = false;
            self.run_bg_action(ctx, "Switching to Hybrid-iGPU Only...", || {
                let (ok, msg) = set_gpu_working_mode("hybrid-igpu");
                ActionOutcome::simple(ok, msg)
            });
        }
    }
}
