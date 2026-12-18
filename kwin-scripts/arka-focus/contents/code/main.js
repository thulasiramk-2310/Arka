// Tell arka-priority which window is in front. The service finds the app from the process id and
// does the rest (and waits 300 ms, so quick Alt+Tab passes do not each cause a change).
function announce(w) {
    // No window in front (empty desktop) or a window without a process id: nothing to say.
    if (!w || !w.pid || w.pid <= 0) {
        return;
    }
    callDBus("org.arka.Priority", "/org/arka/Priority", "org.arka.Priority", "Focused", w.pid);
}

workspace.windowActivated.connect(announce);
announce(workspace.activeWindow);
