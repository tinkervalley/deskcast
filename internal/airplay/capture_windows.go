//go:build windows

package airplay

import (
	"context"
	"fmt"
	"log"
	"os/exec"
	"strconv"
	"strings"
)

func prepareWindowsCapture(ctx context.Context, cfg CaptureConfig) (*CapturePreparation, error) {
	codec := normalizeVideoCodec(cfg.VideoCodec)
	if cfg.VideoCodec == VideoCodecAuto {
		codec = VideoCodecH264
	}
	if codec != VideoCodecH264 {
		return nil, fmt.Errorf("Windows Desktop Duplication capture currently supports H.264 only")
	}
	if cfg.DisplayIndex < 0 {
		return nil, fmt.Errorf("Windows display index must be zero or greater")
	}
	switch cfg.HWAccel {
	case "", "auto", "none", "nvenc":
	default:
		return nil, fmt.Errorf("Windows FFmpeg capture supports -hwaccel auto, none, or nvenc (got %q)", cfg.HWAccel)
	}

	// The installer checks for ddagrab when it packages FFmpeg. Starting a
	// second FFmpeg process here only to read its help can time out on a cold
	// launch before the real capture process has a chance to run.
	if _, err := exec.LookPath("ffmpeg"); err != nil {
		return nil, fmt.Errorf("FFmpeg is required for Windows capture and was not found on PATH: %w", err)
	}

	displays, err := ListDisplays()
	if err != nil {
		return nil, err
	}
	if err := validateWindowsDisplayIndex(displays, cfg.DisplayIndex); err != nil {
		return nil, err
	}

	return &CapturePreparation{
		ctx:               ctx,
		cfg:               cfg,
		kind:              capturePreparationWindows,
		timestampedOutput: false,
	}, nil
}

func validateWindowsDisplayIndex(displays []Display, index int) error {
	for _, display := range displays {
		if display.Index == index {
			return nil
		}
	}
	return fmt.Errorf("display index %d is not an attached output (use -list-displays to see available indices)", index)
}

func buildWindowsFFmpegArgs(cfg CaptureConfig) ([]string, error) {
	fps := cfg.FPS
	if fps <= 0 {
		fps = 30
	}
	if cfg.DisplayIndex < 0 {
		return nil, fmt.Errorf("display index must be zero or greater")
	}
	if normalizeVideoCodec(cfg.VideoCodec) != VideoCodecH264 {
		return nil, fmt.Errorf("Windows FFmpeg capture currently supports H.264 only")
	}

	drawMouse := 0
	if cfg.ShowCursor {
		drawMouse = 1
	}
	adapter := cfg.DisplayIndex/displayOutputsPerAdapter - 1
	output := cfg.DisplayIndex % displayOutputsPerAdapter
	input := strings.Join([]string{
		"ddagrab=output_idx=" + strconv.Itoa(output),
		"draw_mouse=" + strconv.Itoa(drawMouse),
		"framerate=" + strconv.Itoa(fps),
		"output_fmt=8bit",
	}, ":")

	filters := []string{"hwdownload", "format=bgra"}
	if cfg.MaxWidth > 0 && cfg.MaxHeight > 0 {
		width := cfg.MaxWidth &^ 1
		height := cfg.MaxHeight &^ 1
		if width <= 0 || height <= 0 {
			return nil, fmt.Errorf("receiver canvas %dx%d is too small for 4:2:0 H.264", cfg.MaxWidth, cfg.MaxHeight)
		}
		filters = append(filters,
			fmt.Sprintf("scale=w=%d:h=%d:force_original_aspect_ratio=decrease:flags=fast_bilinear", width, height),
			fmt.Sprintf("pad=%d:%d:(ow-iw)/2:(oh-ih)/2:color=black", width, height),
			"setsar=1",
		)
	}
	filters = append(filters, "format=yuv420p")

	bitrate := captureBitrateKbps(cfg)
	maxrate := bitrate + bitrate/4
	bufsize := vbvBufferKbit(bitrate, fps)
	keyint := keyframeIntervalFrames(fps)
	encoder := "libx264"
	encoderArgs := []string{
		"-preset", "superfast",
		"-tune", "zerolatency",
		"-x264-params", "repeat-headers=1:aud=1:sliced-threads=1",
	}
	if cfg.HWAccel == "nvenc" {
		encoder = "h264_nvenc"
		encoderArgs = []string{
			"-preset", "p4",
			"-tune", "ull",
			"-forced-idr", "1",
			"-aud", "1",
		}
	}

	args := []string{
		"-hide_banner",
		"-loglevel", "warning",
		"-nostdin",
	}
	if adapter >= 0 {
		args = append(args, "-init_hw_device", fmt.Sprintf("d3d11va=desktop:%d", adapter),
			"-filter_hw_device", "desktop", "-filter_complex", input+","+strings.Join(filters, ","))
	} else {
		args = append(args, "-f", "lavfi", "-i", input, "-vf", strings.Join(filters, ","))
	}
	args = append(args, "-an", "-c:v", encoder)
	args = append(args, encoderArgs...)
	args = append(args,
		"-b:v", fmt.Sprintf("%dk", bitrate),
		"-maxrate", fmt.Sprintf("%dk", maxrate),
		"-bufsize", fmt.Sprintf("%dk", bufsize),
		"-g", strconv.Itoa(keyint),
		"-keyint_min", strconv.Itoa(keyint),
		"-sc_threshold", "0",
		"-bf", "0",
		"-pix_fmt", "yuv420p",
		"-flush_packets", "1",
		"-f", "h264",
		"pipe:1",
	)
	return args, nil
}

func startPreparedWindowsCapture(startupCtx, lifetimeCtx context.Context, cfg CaptureConfig) (*ScreenCapture, error) {
	startupCtx, cancelStartup := context.WithTimeout(normalizeContext(startupCtx), captureStartupBudget)
	defer cancelStartup()
	lifetimeCtx = normalizeContext(lifetimeCtx)
	captureCtx, cancel := context.WithCancel(lifetimeCtx)

	args, err := buildWindowsFFmpegArgs(cfg)
	if err != nil {
		cancel()
		return nil, err
	}
	ffmpeg, err := exec.LookPath("ffmpeg")
	if err != nil {
		cancel()
		return nil, fmt.Errorf("find FFmpeg: %w", err)
	}
	log.Printf("[CAPTURE] using FFmpeg %q for Desktop Duplication display %d with H.264", ffmpeg, cfg.DisplayIndex)
	dbg("[CAPTURE] ffmpeg %s", strings.Join(args, " "))
	cmd := exec.CommandContext(captureCtx, ffmpeg, args...)

	stdout, err := cmd.StdoutPipe()
	if err != nil {
		cancel()
		return nil, fmt.Errorf("FFmpeg stdout pipe: %w", err)
	}
	stderr, err := cmd.StderrPipe()
	if err != nil {
		cancel()
		_ = stdout.Close()
		return nil, fmt.Errorf("FFmpeg stderr pipe: %w", err)
	}
	waitResult, err := startGStreamerCommand(cmd)
	if err != nil {
		cancel()
		_ = stdout.Close()
		_ = stderr.Close()
		return nil, fmt.Errorf("start FFmpeg: %w", err)
	}

	stderrTail := newCaptureStderrTail()
	go logStderr("FFMPEG", stderr, stderrTail)
	capture := &ScreenCapture{
		cmd:    cmd,
		stdout: stdout,
		cancel: cancel,
		waitCh: make(chan struct{}),
		stderr: stderrTail,
	}
	go func() {
		capture.waitErr = <-waitResult
		close(capture.waitCh)
	}()

	// Allow the real process to use the remaining startup budget, including
	// DLL loading and any first-run endpoint security scan.
	err = probeVideoCaptureStartup(startupCtx, capture, VideoCodecH264, false)
	if err != nil {
		capture.Stop()
		result := fmt.Errorf("Desktop Duplication capture for display %d failed startup validation: %w", cfg.DisplayIndex, err)
		if diagnostics := capture.stderrText(); diagnostics != "" {
			result = fmt.Errorf("%w; FFmpeg stderr: %s", result, diagnostics)
		}
		return nil, result
	}
	return capture, nil
}
