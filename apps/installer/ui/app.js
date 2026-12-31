(() => {
  const tauri = window.__TAURI__;
  const invoke = tauri?.core?.invoke;
  const listen = tauri?.event?.listen;
  const currentWindow = tauri?.window?.getCurrentWindow?.();

  const RING_CIRCUMFERENCE = 2 * Math.PI * 58;

  const INSTALL_STEPS = [
    { id: "prepare", label: "准备环境并停止旧版进程" },
    { id: "extract", label: "解压 Winova 核心程序与组件" },
    { id: "index", label: "配置全盘文件索引与系统索引选项" },
    { id: "shell", label: "写入登录外壳、寻访关联与 ShellHost" },
    { id: "shortcuts", label: "注册系统卸载项与「恢复外壳」快捷方式" },
  ];

  const UNINSTALL_STEPS = [
    { id: "restore-shell", label: "还原 Windows 登录外壳与文件夹关联" },
    { id: "stop-index", label: "移除 Winova 索引并还原 Windows Search" },
    { id: "stop-procs", label: "停止全部 Winova 进程" },
    { id: "explorer", label: "拉回 Windows 原生桌面 (explorer.exe)" },
    { id: "cleanup", label: "清理程序目录、快捷方式与卸载项" },
  ];

  const $ = (id) => document.getElementById(id);

  let bootstrap = {
    mode: "install",
    preview: false,
    version: "0.1.9",
    defaultDir: "C:\\Program Files\\Winova",
    elevated: true,
    payloadFiles: 12,
    payloadMb: 28.4,
    wsearchCurrent: "delayed-auto",
  };
  let busy = false;
  let activeSteps = INSTALL_STEPS;

  function showView(viewId, stageId) {
    for (const id of ["view-install", "view-progress", "view-done", "view-uninstall", "view-uninstall-done"]) {
      $(id).classList.toggle("hidden", id !== viewId);
    }
    for (const id of ["stage-desktop", "stage-progress", "stage-uninstall"]) {
      $(id).classList.toggle("hidden", id !== stageId);
    }
  }

  function syncMiniPreview() {
    const shellOn = $("opt-shell").checked;
    const filemanOn = $("opt-fileman").checked;
    const indexOn = $("opt-index").checked;
    const wsearchToggle = $("opt-wsearch");
    const wsearchRow = $("row-wsearch");

    wsearchToggle.disabled = !indexOn;
    wsearchRow.classList.toggle("disabled", !indexOn);
    if (!indexOn) {
      wsearchToggle.checked = false;
    }

    $("mini-menubar").classList.toggle("mini-dim", !shellOn);
    $("mini-dock").classList.toggle("mini-dim", !shellOn);
    $("mini-fileman").classList.toggle("mini-dim", !filemanOn);
    $("mini-search").classList.toggle("mini-dim", !indexOn);

    const badge = $("mini-index-badge");
    if (indexOn && wsearchToggle.checked) {
      badge.textContent = "单份索引";
      badge.classList.remove("dual");
    } else if (indexOn) {
      badge.textContent = "双份索引";
      badge.classList.add("dual");
    } else {
      badge.textContent = "仅系统";
      badge.classList.add("dual");
    }
  }

  function renderSteps(steps, activeId) {
    activeSteps = steps;
    const list = $("step-list");
    const idx = activeId === "done" ? steps.length : steps.findIndex((s) => s.id === activeId);
    list.innerHTML = steps
      .map((step, i) => {
        const cls = i < idx ? "done" : i === idx ? "active" : "";
        const mark = i < idx ? "✓" : "";
        return `<li class="step-item ${cls}"><span class="step-dot">${mark}</span><span>${step.label}</span></li>`;
      })
      .join("");
  }

  function updateProgress(ev) {
    const pct = Math.max(0, Math.min(100, Number(ev.percent) || 0));
    $("progress-bar-fill").style.width = `${pct}%`;
    $("ring-pct").textContent = `${pct}%`;
    $("ring-sub").textContent = ev.label || "处理中";
    $("progress-detail").textContent = ev.detail || "";
    const offset = RING_CIRCUMFERENCE * (1 - pct / 100);
    $("ring-arc").style.strokeDashoffset = String(offset);
    renderSteps(activeSteps, ev.stepId);
  }

  function renderSummary(containerId, rows) {
    $(containerId).innerHTML = rows
      .map(
        ([k, v, mono]) =>
          `<div class="summary-row"><span class="summary-key">${k}</span><span class="summary-val${mono ? " mono" : ""}">${v}</span></div>`
      )
      .join("");
  }

  function showInstallDone(report) {
    const wsearchText = report.wsearchDisabled
      ? `已停用，原 ${report.wsearchOriginal || "delayed-auto"} 已备份`
      : "保持系统原状";
    renderSummary("done-summary", [
      ["安装目录", report.installDir, true],
      ["登录外壳", report.shellTakenOver ? "已接管，重启后生效" : "未接管，保持原生", false],
      ["寻访接管", report.filemanTakenOver ? "已启用文件夹与 ShellHost 定位" : "未启用", false],
      ["文件索引", report.indexInstalled ? "已注册 Winova NTFS 索引" : "未启用", false],
      ["Windows 原生索引", wsearchText, false],
    ]);

    const warnBox = $("done-warnings");
    if (report.warnings && report.warnings.length > 0) {
      warnBox.innerHTML = report.warnings.map((w) => `<div>• ${w}</div>`).join("");
      warnBox.classList.remove("hidden");
    } else {
      warnBox.classList.add("hidden");
    }
    showView("view-done", "stage-desktop");
  }

  function showUninstallDone(report) {
    const ws = report.wsearchRestored
      ? `已还原为 ${report.wsearchRestored}`
      : "未修改过，保持原状";
    renderSummary("uninstall-summary", [
      ["清理目录", report.installDir, true],
      ["Windows 外壳", report.explorerStarted ? "已还原并启动 explorer.exe" : "已还原注册表", false],
      ["Windows 原生索引", ws, false],
    ]);
    showView("view-uninstall-done", "stage-uninstall");
  }

  function wireControls() {
    $("btn-min").addEventListener("click", () => currentWindow?.minimize());
    $("btn-close").addEventListener("click", () => {
      if (busy) return;
      if (invoke) invoke("finish_and_exit");
      else currentWindow?.close();
    });

    for (const id of ["opt-shell", "opt-fileman", "opt-index", "opt-wsearch"]) {
      $(id).addEventListener("change", syncMiniPreview);
    }

    $("btn-browse").addEventListener("click", async () => {
      if (!invoke) return;
      const picked = await invoke("browse_install_dir", {
        current: $("install-dir").value,
      });
      if (picked) $("install-dir").value = picked;
    });

    $("btn-license").addEventListener("click", () => $("license-modal").classList.remove("hidden"));
    $("btn-license-ok").addEventListener("click", () => $("license-modal").classList.add("hidden"));
    $("license-modal").addEventListener("click", (e) => {
      if (e.target === $("license-modal")) $("license-modal").classList.add("hidden");
    });

    $("btn-start-install").addEventListener("click", async () => {
      if (busy || !invoke) return;
      $("install-error").classList.add("hidden");
      const options = {
        installDir: $("install-dir").value.trim(),
        takeoverShell: $("opt-shell").checked,
        takeoverFileman: $("opt-fileman").checked,
        installIndex: $("opt-index").checked,
        disableWsearch: $("opt-index").checked && $("opt-wsearch").checked,
        desktopRecoveryShortcut: $("opt-recovery").checked,
      };
      if (!options.installDir) {
        $("install-error").textContent = "请先填写或选择一个有效的安装目录。";
        $("install-error").classList.remove("hidden");
        return;
      }
      busy = true;
      $("progress-title").textContent = "正在安装 Winova";
      renderSteps(INSTALL_STEPS, "prepare");
      updateProgress({ percent: 6, stepId: "prepare", label: "准备中", detail: "正在准备安装环境..." });
      showView("view-progress", "stage-progress");
      try {
        const report = await invoke("start_install", { options });
        busy = false;
        showInstallDone(report);
      } catch (err) {
        busy = false;
        showView("view-install", "stage-desktop");
        $("install-error").textContent = String(err);
        $("install-error").classList.remove("hidden");
      }
    });

    $("btn-later").addEventListener("click", () => invoke?.("finish_and_exit"));
    $("btn-reboot").addEventListener("click", async () => {
      if (!invoke) return;
      try {
        await invoke("reboot_computer");
      } catch (err) {
        const warnBox = $("done-warnings");
        warnBox.textContent = String(err);
        warnBox.classList.remove("hidden");
      }
    });

    $("btn-cancel-uninstall").addEventListener("click", () => invoke?.("finish_and_exit"));
    $("btn-uninstall-close").addEventListener("click", () => invoke?.("finish_and_exit"));
    $("btn-start-uninstall").addEventListener("click", async () => {
      if (busy || !invoke) return;
      $("uninstall-error").classList.add("hidden");
      busy = true;
      $("progress-title").textContent = "正在卸载并还原系统";
      renderSteps(UNINSTALL_STEPS, "restore-shell");
      updateProgress({ percent: 10, stepId: "restore-shell", label: "还原中", detail: "正在还原登录外壳..." });
      showView("view-progress", "stage-progress");
      try {
        const report = await invoke("start_uninstall", {
          installDir: bootstrap.defaultDir,
        });
        busy = false;
        showUninstallDone(report);
      } catch (err) {
        busy = false;
        showView("view-uninstall", "stage-uninstall");
        $("uninstall-error").textContent = String(err);
        $("uninstall-error").classList.remove("hidden");
      }
    });
  }

  async function init() {
    wireControls();
    if (listen) {
      await listen("setup-progress", (event) => updateProgress(event.payload));
    }
    if (invoke) {
      bootstrap = await invoke("get_bootstrap");
    }

    $("brand-version").textContent = bootstrap.version;
    $("install-dir").value = bootstrap.defaultDir;
    $("uninstall-dir").textContent = bootstrap.defaultDir;
    if (bootstrap.payloadMb > 0.1) {
      $("payload-size-hint").textContent = `${bootstrap.payloadFiles} 个文件，约 ${bootstrap.payloadMb.toFixed(1)} MB`;
    }
    if (bootstrap.preview) {
      $("preview-pill").classList.remove("hidden");
    }
    if (bootstrap.wsearchCurrent === "disabled") {
      $("wsearch-status-hint").textContent = "检测到系统索引当前已关闭";
    }

    syncMiniPreview();

    if (bootstrap.mode === "uninstall") {
      showView("view-uninstall", "stage-uninstall");
    } else if (bootstrap.mode === "progress") {
      $("progress-title").textContent = "正在安装 Winova";
      renderSteps(INSTALL_STEPS, "index");
      showView("view-progress", "stage-progress");
      updateProgress({
        percent: 72,
        stepId: "index",
        label: "切换索引服务",
        detail: "备份原状态并停用 Windows Search (WSearch)",
      });
    } else if (bootstrap.mode === "done") {
      showInstallDone({
        installDir: bootstrap.defaultDir,
        version: bootstrap.version,
        wsearchDisabled: true,
        wsearchOriginal: "delayed-auto",
        shellTakenOver: true,
        filemanTakenOver: true,
        indexInstalled: true,
        warnings: [],
      });
    } else {
      showView("view-install", "stage-desktop");
    }
  }

  init();
})();
