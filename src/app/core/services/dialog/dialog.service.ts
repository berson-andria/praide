import { Injectable, inject } from '@angular/core';
import { Dialog } from '@angular/cdk/dialog';
import { ComponentType } from '@angular/cdk/overlay';
import { DialogWrapper } from './dialog';
import { DialogConfig } from '@angular/cdk/dialog';
import { GitBranchComponent } from '../../../feature/git/features/branch/branch';
import { Search } from '../../../feature/search/search';
import { Settings } from '../../../feature/setting/settings';
import { WorkflowPicker } from '../../../feature/setting/workflow-picker/workflow-picker';
import type { Section, SettingTargetScope } from '../../../feature/setting/settings.registry';

@Injectable({
  providedIn: 'root',
})
export class DialogService {
  private cdkDialog = inject(Dialog);

  open<R = any, D = any>(component: ComponentType<any>, config: CustomDialogConfig<D> = {}) {
    return this.cdkDialog.open<R>(DialogWrapper, {
      width: config.width ?? '40vw',
      maxHeight: config.maxHeight ?? '80vh',
      disableClose: config.disableClose ?? false,
      role: config.role || 'dialog',
      data: {
        title: config.title,
        childComponent: component,
        childData: config.data,
      },
    });
  }

  openGitBranch() {
    this.open(GitBranchComponent);
  }

  openWorkflowPicker() {
    this.open(WorkflowPicker, { width: 'min(92vw, 680px)' });
  }

  openSearchDialog() {
    this.open(Search);
  }
  openSettingDialog(category?: Section['id'], scope?: SettingTargetScope) {
    this.open(Settings, {
      width: 'min(92vw, 980px)',
      data:
        category || scope
          ? {
              ...(category ? { initialCategory: category } : {}),
              ...(scope ? { initialScope: scope } : {}),
            }
          : undefined,
    });
  }
}

export interface CustomDialogConfig<D = any> extends DialogConfig<D> {
  title?: string;
}
