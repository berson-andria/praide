import { Injectable } from '@angular/core';
import { currentMonitor, getCurrentWindow, PhysicalSize } from '@tauri-apps/api/window';

/** Keeps the launcher compact and gives the workspace the full desktop area. */
@Injectable({ providedIn: 'root' })
export class WindowLayoutService {
  private readonly window = getCurrentWindow();

  async showWelcome(): Promise<void> {
    try {
      if (await this.window.isFullscreen()) await this.window.setFullscreen(false);
      if (await this.window.isMaximized()) await this.window.unmaximize();
      const monitor = await currentMonitor();
      if (monitor) {
        await this.window.setSize(
          new PhysicalSize(Math.round(monitor.size.width * 0.9), Math.round(monitor.size.height * 0.9)),
        );
        await this.window.center();
      }
    } catch {
      // Browser previews have no native window or monitor APIs.
    }
  }

  async showWorkspace(): Promise<void> {
    try {
      if (await this.window.isFullscreen()) await this.window.setFullscreen(false);
      if (!(await this.window.isMaximized())) await this.window.maximize();
    } catch {
      // Browser previews have no native window APIs.
    }
  }
}
