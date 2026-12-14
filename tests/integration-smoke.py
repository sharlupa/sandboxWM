#!/usr/bin/env python3
"""Isolated nested smoke test. Requires Weston, foot, wl-clipboard, grim, Xwayland and a C compiler.
Run after cargo build: python3 tests/integration-smoke.py
No existing display, user configuration or portal service is changed.
"""
import json
import os
from pathlib import Path
import re
import signal
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("SANDBOXWM_TEST_BINARY", ROOT / "target/debug/sandboxWM"))


def wait_for(predicate, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError("timed out waiting for compositor")


def main():
    for binary in ("weston", "foot", "wl-copy", "wl-paste", "Xwayland", "cc", "grim"):
        if not shutil.which(binary):
            raise SystemExit(f"missing integration-test dependency: {binary}")
    processes = []
    with tempfile.TemporaryDirectory(prefix="sandboxwm-smoke-") as temp:
        temp = Path(temp)
        runtime = temp / "run"
        runtime.mkdir(mode=0o700)
        config = temp / "config"
        config.mkdir()
        config_file = config / "config.toml"
        config_file.write_text('floating_apps = ["smoke-test"]\n[session]\nenabled = false\n[input]\nlayout = "us,ru"\noptions = "grp:alt_shift_toggle"\n')
        env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), SANDBOXWM_CONFIG=str(config),
                   XDG_STATE_HOME=str(temp / "state"), LIBGL_ALWAYS_SOFTWARE="1")
        env.pop("DISPLAY", None)
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("SANDBOXWM_SOCKET", None)
        log = temp / "wm.log"
        host_log = temp / "weston.log"

        def spawn(args, child_env=env, **kwargs):
            process = subprocess.Popen(args, env=child_env, **kwargs)
            processes.append(process)
            return process

        def msg(command):
            result = subprocess.run([str(BINARY), "msg", *command],
                                    env=client_env, capture_output=True, text=True, timeout=5)
            assert result.returncode == 0, result.stderr + result.stdout
            return json.loads(result.stdout)

        try:
            with host_log.open("w") as host_output, log.open("w") as output:
                spawn(["weston", "--backend=headless-backend.so", "--socket=smoke-host", "--idle-time=0", "--width=1280", "--height=720"], stdout=host_output, stderr=host_output)
                wait_for(lambda: (runtime / "smoke-host").exists())
                wm_env = dict(env, WAYLAND_DISPLAY="smoke-host")
                wm = spawn([str(BINARY)], wm_env, stdout=output, stderr=output)
                socket = wait_for(lambda: next(runtime.glob("sandboxwm-*.sock"), None))
                name = wait_for(lambda: re.search(r"Сокет: (\S+)", log.read_text()))[1]
                xdisplay = wait_for(lambda: re.search(r"DISPLAY=(:\d+)", log.read_text()))[1]
                client_env = dict(env, WAYLAND_DISPLAY=name, DISPLAY=xdisplay, SANDBOXWM_SOCKET=str(socket))
                spawn(["foot", "--app-id=smoke-test", "sh", "-c", "sleep 30"], client_env, stdout=output, stderr=output)
                subprocess.run(["cc", str(ROOT / "tests/fixtures/xselection.c"), "-lX11", "-o", str(temp / "xselection")], check=True)
                time.sleep(.3)
                for atom, flag in [("CLIPBOARD", []), ("PRIMARY", ["--primary"])]:
                    text = "Wayland → X11: Привет мир"
                    subprocess.run(["wl-copy", *flag, "--type", "text/plain;charset=utf-8", text], env=client_env, check=True, timeout=5)
                    result = subprocess.run([str(temp / "xselection"), "read", atom], env=client_env, capture_output=True, text=True, timeout=15)
                    assert result.returncode == 0 and result.stdout == text, (atom, "Wayland → X11", result.returncode, result.stdout, result.stderr)
                    text = "X11 → Wayland: clipboard works"
                    writer = spawn([str(temp / "xselection"), "write", atom, text], client_env, stdout=subprocess.PIPE, text=True)
                    assert writer.stdout.readline().strip() == "ready"
                    def paste_matches():
                        result = subprocess.run(["wl-paste", *flag, "--no-newline"], env=client_env, capture_output=True, text=True, timeout=5)
                        return result.returncode == 0 and result.stdout == text
                    wait_for(paste_matches, seconds=5)
                    writer.terminate()
                    writer.wait(timeout=3)
                assert msg(["outputs"])["outputs"]
                def foot_window():
                    windows = msg(["windows"])["windows"]
                    return next((w for w in windows if w["app_id"] == "smoke-test"), None)
                assert wait_for(foot_window)["floating"]
                msg(["floating"])
                wait_for(lambda: not foot_window()["floating"])
                msg(["floating"])
                wait_for(lambda: foot_window()["floating"])
                for command in (["floating"], ["fullscreen"], ["fullscreen"], ["workspace", "2"], ["workspace", "1"]):
                    assert msg(command)["ok"]
                children = Path(f"/proc/{wm.pid}/task/{wm.pid}/children").read_text().split()
                xwayland_pid = next(int(pid) for pid in children if Path(f"/proc/{pid}/comm").read_text().strip() == "Xwayland")
                os.kill(xwayland_pid, signal.SIGKILL)
                wait_for(lambda: len(re.findall(r"XWayland готов: DISPLAY=", log.read_text())) >= 2)
                client_env["DISPLAY"] = re.findall(r"DISPLAY=(:\d+)", log.read_text())[-1]
                text = "clipboard after Xwayland restart"
                subprocess.run(["wl-copy", text], env=client_env, check=True, timeout=5)
                result = subprocess.run([str(temp / "xselection"), "read", "CLIPBOARD"], env=client_env, capture_output=True, text=True, timeout=15)
                assert result.returncode == 0 and result.stdout == text, result
                config_file.write_text('[input]\nlayout = "us"\n[session]\nenabled = false\n[rendering]\nbackground = "#132337"\n')
                wait_for(lambda: "[config] configuration reloaded" in log.read_text())
                config_file.write_text('invalid = [\n')
                wait_for(lambda: "[config] reload failed, keeping active config" in log.read_text())
                assert msg(["outputs"])["ok"]
                subprocess.run(["grim", str(temp / "capture.png")], env=client_env, check=True, timeout=5)
                assert (temp / "capture.png").stat().st_size > 100
                assert msg(["quit"])["ok"]
                wm.wait(timeout=5)
                assert wm.returncode == 0, log.read_text()
                print("PASS: isolated nested startup, UTF-8 clipboard and primary both directions, IPC, floating/fullscreen/workspaces, config reload/rejection, Xwayland crash recovery, screencopy, clean exit")
        except BaseException:
            print(log.read_text() if log.exists() else "no WM log")
            print(host_log.read_text() if host_log.exists() else "no Weston log")
            raise
        finally:
            for process in reversed(processes):
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


if __name__ == "__main__":
    main()
