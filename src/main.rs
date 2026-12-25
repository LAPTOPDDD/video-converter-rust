#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const FORMATS: &[&str] = &[
    "MP4", "MKV", "AVI", "MOV", "WMV", "WEBM", "FLV", "MPG", "TS", "GIF",
];

fn format_extension(fmt: &str) -> &'static str {
    match fmt {
        "MP4" => "mp4",
        "MKV" => "mkv",
        "AVI" => "avi",
        "MOV" => "mov",
        "WMV" => "wmv",
        "WEBM" => "webm",
        "FLV" => "flv",
        "MPG" => "mpg",
        "TS" => "ts",
        "GIF" => "gif",
        _ => "mp4",
    }
}

fn format_from_extension(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        "mp4" | "m4v" => Some("MP4"),
        "mkv" => Some("MKV"),
        "avi" => Some("AVI"),
        "mov" => Some("MOV"),
        "wmv" => Some("WMV"),
        "webm" => Some("WEBM"),
        "flv" => Some("FLV"),
        "mpg" | "mpeg" => Some("MPG"),
        "ts" | "mts" | "m2ts" => Some("TS"),
        "gif" => Some("GIF"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
enum WorkerMsg {
    Progress(f32),          // 0.0..=1.0
    Status(String),
    Done(Result<PathBuf, String>),
}

struct VideoConverterApp {
    input_path: Option<PathBuf>,
    from_format: String,
    to_format: String,
    progress: f32,
    status: String,
    is_converting: bool,
    rx: Option<Receiver<WorkerMsg>>,
    last_output: Option<PathBuf>,
}

impl Default for VideoConverterApp {
    fn default() -> Self {
        Self {
            input_path: None,
            from_format: "MP4".to_string(),
            to_format: "MKV".to_string(),
            progress: 0.0,
            status: "Выберите файл для конвертации.".to_string(),
            is_converting: false,
            rx: None,
            last_output: None,
        }
    }
}

impl VideoConverterApp {
    fn pick_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Видео", &["mp4", "mkv", "avi", "mov", "wmv", "webm", "flv", "mpg", "mpeg", "ts", "mts", "m2ts", "gif", "m4v", "3gp"])
            .add_filter("Все файлы", &["*"])
            .pick_file()
        {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if let Some(fmt) = format_from_extension(ext) {
                    self.from_format = fmt.to_string();
                    // pick a different default target
                    if self.to_format == self.from_format {
                        self.to_format = if self.from_format == "MP4" { "MKV".to_string() } else { "MP4".to_string() };
                    }
                }
            }
            self.status = format!("Файл выбран: {}", path.display());
            self.input_path = Some(path);
            self.progress = 0.0;
            self.last_output = None;
        }
    }

    fn can_convert(&self) -> bool {
        !self.is_converting && self.input_path.is_some() && self.from_format != self.to_format
    }

    fn start_conversion(&mut self) {
        let Some(input) = self.input_path.clone() else {
            self.status = "Сначала выберите файл.".to_string();
            return;
        };
        if self.from_format == self.to_format {
            self.status = "Форматы совпадают — выберите другой формат назначения.".to_string();
            return;
        }

        let out_ext = format_extension(&self.to_format);
        let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
        let parent = input.parent().unwrap_or_else(|| Path::new("."));
        let mut output = parent.join(format!("{}_converted.{}", stem, out_ext));
        // avoid overwriting
        let mut n = 1u32;
        while output.exists() {
            output = parent.join(format!("{}_converted_{}.{}", stem, n, out_ext));
            n += 1;
            if n > 999 { break; }
        }

        let (tx, rx): (Sender<WorkerMsg>, Receiver<WorkerMsg>) = mpsc::channel();
        self.rx = Some(rx);
        self.is_converting = true;
        self.progress = 0.0;
        self.status = "Запуск ffmpeg...".to_string();
        self.last_output = None;

        let to_format = self.to_format.clone();

        thread::spawn(move || {
            run_ffmpeg(input, output, to_format, tx);
        });
    }

    fn poll_worker(&mut self) {
        let mut done_msg: Option<Result<PathBuf, String>> = None;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    WorkerMsg::Progress(p) => {
                        self.progress = p.clamp(0.0, 1.0);
                    }
                    WorkerMsg::Status(s) => {
                        self.status = s;
                    }
                    WorkerMsg::Done(res) => {
                        done_msg = Some(res);
                    }
                }
            }
        }
        if let Some(res) = done_msg {
            self.is_converting = false;
            self.rx = None;
            match res {
                Ok(out) => {
                    self.progress = 1.0;
                    self.status = format!("Готово: {}", out.display());
                    self.last_output = Some(out);
                }
                Err(e) => {
                    self.status = format!("Ошибка: {}", e);
                }
            }
        }
    }

    fn ui_top_menu(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("Файл", |ui| {
                    if ui.button("📂  Выбрать файл для конвертации...").clicked() {
                        self.pick_file();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Выход").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("Справка", |ui| {
                    ui.label("Video Converter v0.1.0");
                    ui.label("Конвертация через FFmpeg.");
                    ui.separator();
                    ui.label("FFmpeg должен быть установлен и доступен в PATH.");
                });
            });
        });
    }

    fn ui_main(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(8.0);
            ui.heading("🎬  Video Converter");
            ui.label(egui::RichText::new("Простой конвертер видео на FFmpeg").color(egui::Color32::from_gray(160)));
            ui.add_space(14.0);

            // Format selectors row
            ui.group(|ui| {
                ui.set_min_width(ui.available_width());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Из формата").strong());
                        egui::ComboBox::from_id_source("from_format")
                            .selected_text(self.from_format.clone())
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for fmt in FORMATS {
                                    ui.selectable_value(&mut self.from_format, (*fmt).to_string(), *fmt);
                                }
                            });
                    });

                    ui.add_space(20.0);
                    ui.vertical(|ui| {
                        ui.add_space(18.0);
                        ui.label(egui::RichText::new("➜").size(22.0).color(egui::Color32::from_rgb(120, 180, 255)));
                    });
                    ui.add_space(20.0);

                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("В формат").strong());
                        egui::ComboBox::from_id_source("to_format")
                            .selected_text(self.to_format.clone())
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for fmt in FORMATS {
                                    ui.selectable_value(&mut self.to_format, (*fmt).to_string(), *fmt);
                                }
                            });
                    });
                });
                ui.add_space(6.0);
            });

            ui.add_space(14.0);

            // File selection
            ui.group(|ui| {
                ui.set_min_width(ui.available_width());
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Файл:").strong());
                    let file_text = self.input_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "— не выбран —".to_string());
                    ui.label(egui::RichText::new(file_text).color(egui::Color32::from_gray(200)));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.is_converting, egui::Button::new("📂  Выбрать файл...")).clicked() {
                        self.pick_file();
                    }
                    ui.add_space(10.0);
                    let convert_btn = egui::Button::new(egui::RichText::new("▶  Конвертировать").strong())
                        .fill(egui::Color32::from_rgb(40, 120, 80));
                    if ui.add_enabled(self.can_convert(), convert_btn).clicked() {
                        self.start_conversion();
                    }
                });
                ui.add_space(4.0);
            });

            ui.add_space(16.0);

            // Progress
            ui.label(egui::RichText::new("Прогресс конвертации").strong());
            ui.add_space(4.0);
            let bar = egui::ProgressBar::new(self.progress)
                .show_percentage()
                .animate(self.is_converting);
            ui.add(bar);
            ui.add_space(6.0);

            // Status
            let status_color = if self.status.starts_with("Ошибка") {
                egui::Color32::from_rgb(255, 120, 120)
            } else if self.status.starts_with("Готово") {
                egui::Color32::from_rgb(120, 220, 140)
            } else {
                egui::Color32::from_gray(210)
            };
            ui.label(egui::RichText::new(&self.status).color(status_color));

            if let Some(out) = &self.last_output {
                ui.add_space(6.0);
                if ui.small_button("Открыть папку с результатом").clicked() {
                    if let Some(parent) = out.parent() {
                        let _ = open_folder(parent);
                    }
                }
            }

            ui.add_space(18.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(egui::RichText::new("Подсказка: для работы нужен установленный FFmpeg (доступен в PATH).")
                .small()
                .color(egui::Color32::from_gray(140)));
        });
    }
}

impl eframe::App for VideoConverterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        if self.is_converting {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.ui_top_menu(ctx);
        self.ui_main(ctx);
    }
}

fn open_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        return Ok(());
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

fn parse_time_to_seconds(s: &str) -> Option<f64> {
    // HH:MM:SS.xx or MM:SS.xx
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() == 3 {
        let h: f64 = parts[0].parse().ok()?;
        let m: f64 = parts[1].parse().ok()?;
        let sec: f64 = parts[2].parse().ok()?;
        return Some(h * 3600.0 + m * 60.0 + sec);
    }
    if parts.len() == 2 {
        let m: f64 = parts[0].parse().ok()?;
        let sec: f64 = parts[1].parse().ok()?;
        return Some(m * 60.0 + sec);
    }
    None
}

fn extract_duration_seconds(text: &str) -> Option<f64> {
    // look for "Duration: HH:MM:SS.xx"
    for line in text.lines() {
        if let Some(pos) = line.find("Duration:") {
            let rest = &line[pos + "Duration:".len()..];
            let time_str = rest.split(',').next().unwrap_or("").trim();
            if let Some(sec) = parse_time_to_seconds(time_str) {
                if sec > 0.0 {
                    return Some(sec);
                }
            }
        }
    }
    None
}

fn extract_time_seconds(text: &str) -> Option<f64> {
    // look for "time=HH:MM:SS.xx"
    if let Some(pos) = text.rfind("time=") {
        let rest = &text[pos + "time=".len()..];
        let token = rest.split_whitespace().next().unwrap_or("").trim();
        return parse_time_to_seconds(token);
    }
    None
}

fn build_ffmpeg_args(input: &Path, output: &Path, to_format: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-i".into(),
        input.to_string_lossy().to_string(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "info".into(),
        "-progress".into(),
        "pipe:2".into(),
    ];

    match to_format {
        "MP4" => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"].map(String::from));
        }
        "MKV" => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac", "-b:a", "192k"].map(String::from));
        }
        "AVI" => {
            args.extend(["-c:v", "mpeg4", "-q:v", "5", "-c:a", "libmp3lame", "-q:a", "4"].map(String::from));
        }
        "MOV" => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac", "-b:a", "192k"].map(String::from));
        }
        "WMV" => {
            args.extend(["-c:v", "wmv2", "-b:v", "2M", "-c:a", "wmav2", "-b:a", "192k"].map(String::from));
        }
        "WEBM" => {
            args.extend(["-c:v", "libvpx-vp9", "-crf", "30", "-b:v", "0", "-c:a", "libopus", "-b:a", "128k"].map(String::from));
        }
        "FLV" => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac", "-b:a", "192k"].map(String::from));
        }
        "MPG" => {
            args.extend(["-c:v", "mpeg2video", "-q:v", "5", "-c:a", "mp2", "-b:a", "192k"].map(String::from));
        }
        "TS" => {
            args.extend(["-c:v", "libx264", "-preset", "medium", "-crf", "23", "-c:a", "aac", "-b:a", "192k", "-f", "mpegts"].map(String::from));
        }
        "GIF" => {
            // generate palette for better quality
            // simple single-pass GIF
            args.extend(["-vf", "fps=12,scale=640:-1:flags=lanczos", "-loop", "0"].map(String::from));
        }
        _ => {
            args.extend(["-c", "copy"].map(String::from));
        }
    }

    args.push(output.to_string_lossy().to_string());
    args
}

fn run_ffmpeg(input: PathBuf, output: PathBuf, to_format: String, tx: Sender<WorkerMsg>) {
    let args = build_ffmpeg_args(&input, &output, &to_format);
    let _ = tx.send(WorkerMsg::Status("Конвертация запущена...".to_string()));

    let mut cmd = Command::new("ffmpeg");
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child: Child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                "FFmpeg не найден. Установите FFmpeg и добавьте его в PATH.".to_string()
            } else {
                format!("Не удалось запустить FFmpeg: {}", e)
            };
            let _ = tx.send(WorkerMsg::Done(Err(msg)));
            return;
        }
    };

    let stderr = match child.stderr.take() {
        Some(s) => s,
        None => {
            let _ = tx.send(WorkerMsg::Done(Err("Не удалось прочитать вывод FFmpeg.".to_string())));
            let _ = child.kill();
            return;
        }
    };

    // Read stderr incrementally to parse progress
    use std::io::Read;
    let mut reader = std::io::BufReader::new(stderr);
    let mut buf = [0u8; 1024];
    let mut accumulator = String::new();
    let mut total_duration: Option<f64> = None;
    let mut last_progress_sent = 0.0f32;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = String::from_utf8_lossy(&buf[..n]);
                accumulator.push_str(&chunk);
                // keep accumulator bounded
                if accumulator.len() > 20000 {
                    let drain_to = accumulator.len() - 8000;
                    accumulator.drain(..drain_to);
                }

                if total_duration.is_none() {
                    if let Some(d) = extract_duration_seconds(&accumulator) {
                        total_duration = Some(d);
                    }
                }

                if let (Some(total), Some(current)) = (total_duration, extract_time_seconds(&accumulator)) {
                    if total > 0.0 {
                        let p = (current / total) as f32;
                        if (p - last_progress_sent).abs() >= 0.005 || p >= 1.0 {
                            last_progress_sent = p;
                            let _ = tx.send(WorkerMsg::Progress(p.clamp(0.0, 0.99)));
                            let pct = (p * 100.0).clamp(0.0, 99.0);
                            let _ = tx.send(WorkerMsg::Status(format!("Конвертация... {:.1}% ({} / {})", pct, format_seconds(current), format_seconds(total))));
                        }
                    }
                } else if let Some(current) = extract_time_seconds(&accumulator) {
                    let _ = tx.send(WorkerMsg::Status(format!("Конвертация... обработано {}", format_seconds(current))));
                }
            }
            Err(_) => break,
        }
    }

    let status = child.wait();
    match status {
        Ok(s) if s.success() => {
            let _ = tx.send(WorkerMsg::Progress(1.0));
            let _ = tx.send(WorkerMsg::Done(Ok(output)));
        }
        Ok(s) => {
            // try to extract last useful lines from accumulator
            let tail = accumulator
                .lines()
                .rev()
                .filter(|l| !l.trim().is_empty())
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ");
            let msg = if tail.is_empty() {
                format!("FFmpeg завершился с ошибкой (код: {:?}).", s.code())
            } else {
                format!("FFmpeg ошибка (код: {:?}): {}", s.code(), tail.chars().take(400).collect::<String>())
            };
            let _ = tx.send(WorkerMsg::Done(Err(msg)));
        }
        Err(e) => {
            let _ = tx.send(WorkerMsg::Done(Err(format!("Ошибка ожидания процесса: {}", e))));
        }
    }
}

fn format_seconds(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "00:00".to_string();
    }
    let total = sec.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 420.0])
            .with_min_inner_size([640.0, 380.0])
            .with_title("Video Converter"),
        ..Default::default()
    };

    eframe::run_native(
        "Video Converter",
        options,
        Box::new(|cc| {
            // A bit of styling for a clean modern look
            let mut style = (*cc.egui_ctx.style()).clone();
            style.spacing.item_spacing = egui::vec2(10.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            style.visuals = egui::Visuals::dark();
            style.visuals.widgets.inactive.rounding = egui::Rounding::same(6.0);
            style.visuals.widgets.hovered.rounding = egui::Rounding::same(6.0);
            style.visuals.widgets.active.rounding = egui::Rounding::same(6.0);
            style.visuals.selection.bg_fill = egui::Color32::from_rgb(50, 120, 200);
            cc.egui_ctx.set_style(style);
            Ok(Box::new(VideoConverterApp::default()))
        }),
    )
}
