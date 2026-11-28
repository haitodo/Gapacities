/* Minimal Manifest V3 Chrome Extension API declarations (zero external @types/chrome dependency) */
declare namespace chrome {
  namespace runtime {
    const lastError: { message?: string } | undefined;
    function getURL(path: string): string;
    function sendNativeMessage(
      application: string,
      message: Record<string, unknown>,
      responseCallback?: (response: any) => void,
    ): void;
    const onInstalled: { addListener(callback: () => void): void };
    const onStartup: { addListener(callback: () => void): void };
  }

  namespace contextMenus {
    interface OnClickData {
      menuItemId: string | number;
      pageUrl?: string;
      selectionText?: string;
      srcUrl?: string;
    }
    function removeAll(callback?: () => void): void;
    function create(createProperties: {
      id: string;
      title: string;
      contexts: string[];
    }): void;
    const onClicked: {
      addListener(callback: (info: OnClickData, tab?: tabs.Tab) => void): void;
    };
  }

  namespace tabs {
    interface Tab {
      id?: number;
      windowId?: number;
      url?: string;
      title?: string;
      favIconUrl?: string;
    }
    function query(queryInfo: { active?: boolean; currentWindow?: boolean }): Promise<Tab[]>;
    function get(tabId: number): Promise<Tab>;
    function captureVisibleTab(
      windowId: number,
      options: { format: "png" | "jpeg"; quality?: number },
      callback: (dataUrl: string) => void,
    ): void;
  }

  namespace windows {
    const WINDOW_ID_CURRENT: number;
    function create(createData: {
      url: string;
      type?: "normal" | "popup";
      width?: number;
      height?: number;
      focused?: boolean;
    }): Promise<unknown>;
  }

  namespace action {
    function openPopup(): Promise<void>;
  }

  namespace scripting {
    function executeScript<T = unknown>(injection: {
      target: { tabId: number };
      func: () => T;
    }): Promise<Array<{ result?: T }>>;
  }

  namespace storage {
    interface StorageArea {
      get(keys?: string | string[] | Record<string, unknown>): Promise<Record<string, unknown>>;
      set(items: Record<string, unknown>): Promise<void>;
      remove(keys: string | string[]): Promise<void>;
    }
    const session: StorageArea;
  }
}
