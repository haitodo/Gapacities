import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cloud,
  Copy,
  DatabaseBackup,
  Download,
  FileOutput,
  FileText,
  FolderInput,
  FolderOpen,
  Gauge,
  Globe,
  HardDrive,
  KeyRound,
  Keyboard,
  Languages,
  Layers,
  Loader2,
  Lock,
  Palette,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Star,
  Tag as TagIcon,
  Trash2,
  Type,
  Upload,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { translate, useI18n, type Language } from "../i18n";
import type {
  BackupSnapshotInfo,
  BrowserExtensionStatus,
  DataViewMode,
  DeleteSpaceResult,
  ObjectType,
  PageLayout,
  PropertyDefinition,
  SecurityStatus,
  SpaceBootstrap,
  VaultHealthReport,
} from "../types/models";
import { DeleteSpaceConfirmModal } from "./DeleteSpaceConfirmModal";
import { CloudflareFreeTierMonitor } from "./CloudflareFreeTierMonitor";
import { SyncSettingsPanel } from "./SyncSettingsPanel";
import { AVAILABLE_ICONS, StudioIcon } from "./Icon";
import { COLOR_PALETTE, getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import {
  HEATMAP_COLOR_OPTIONS,
  resolveObjectTypeUiConfig,
  saveObjectTypeUiConfig,
  UI_FONT_STACKS,
  type EditorPreferences,
  type FontPreset,
  type HomePreferences,
  type ObjectTypeUiConfig,
  type StartupView,
  type ThemeId,
  type UiFontPreset,
} from "../utils/preferences";
import { flushAllPendingSaves } from "../utils/flushRegistry";
import { isWeblinkAutoFetchEnabled, setWeblinkAutoFetchEnabled } from "../utils/url";

export type SettingsSection =
  | "appearance"
  | "editor"
  | "shortcuts"
  | "space"
  | "object_types"
  | "tags_collections"
  | "browser_clipper"
  | "sync"
  | "cloudflare"
  | "security"
  | "backup"
  | "migration";

interface SettingsModalProps {
  bootstrap: SpaceBootstrap;
  initialSection?: SettingsSection;
  initialObjectTypeId?: string | null; // Pass "__new__" to open New Object Type editor directly
  theme: ThemeId;
  uiFontPreset: UiFontPreset;
  fontPreset: FontPreset;
  editorFontSize: number;
  editorPrefs: EditorPreferences;
  homePrefs: HomePreferences;
  securityStatus: SecurityStatus;
  autoSyncEnabled?: boolean;
  syncRevision?: number;
  onToggleAutoSync?: (enabled: boolean) => void;
  onChangeTheme: (t: ThemeId) => void;
  onChangeUiFontPreset: (f: UiFontPreset) => void;
  onChangeFontPreset: (f: FontPreset) => void;
  onChangeEditorFontSize: (sz: number) => void;
  onChangeEditorPrefs: (p: EditorPreferences) => void;
  onChangeHomePrefs: (patch: Partial<HomePreferences>) => void;
  onTypeUiConfigChanged: () => void;
  onBootstrapRefresh: () => void;
  onSwitchSpace?: (spaceId: string) => void;
  onSpaceDeleted?: (result: DeleteSpaceResult, deletedSpaceName: string) => void;
  onSecurityUpdated: (s: SecurityStatus) => void;
  onVaultRestored: () => void;
  onOpenTagsView?: () => void;
  onOpenTemplateEditor?: (templateId: string) => void;
  onClose: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export const SettingsModal: React.FC<SettingsModalProps> = ({
  bootstrap,
  initialSection = "appearance",
  initialObjectTypeId = null,
  theme,
  uiFontPreset,
  fontPreset,
  editorFontSize,
  editorPrefs,
  homePrefs,
  securityStatus,
  autoSyncEnabled,
  syncRevision = 0,
  onToggleAutoSync,
  onChangeTheme,
  onChangeUiFontPreset,
  onChangeFontPreset,
  onChangeEditorFontSize,
  onChangeEditorPrefs,
  onChangeHomePrefs,
  onTypeUiConfigChanged,
  onBootstrapRefresh,
  onSwitchSpace,
  onSpaceDeleted,
  onSecurityUpdated,
  onVaultRestored,
  onOpenTagsView,
  onOpenTemplateEditor,
  onClose,
  onToast,
}) => {
  const { lang, setLang, t, typeName, typePlural, colorLabel } = useI18n();
  const [section, setSection] = useState<SettingsSection>(
    initialObjectTypeId ? "object_types" : initialSection,
  );
  const [navQuery, setNavQuery] = useState("");
  const [selectedTypeId, setSelectedTypeId] = useState<string | null>(initialObjectTypeId);

  // Diagnostics / Security / Backup state
  const [health, setHealth] = useState<VaultHealthReport | null>(null);
  const [snapshots, setSnapshots] = useState<BackupSnapshotInfo[]>([]);
  const [diagLoading, setDiagLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const diagSeqRef = useRef(0);
  const loadedBackupDiagRef = useRef(false);
  const [newPass, setNewPass] = useState("");
  const [confirmPass, setConfirmPass] = useState("");
  const [disablePass, setDisablePass] = useState("");
  const [changeCurPass, setChangeCurPass] = useState("");
  const [changeNewPass, setChangeNewPass] = useState("");
  const [changeConfirmPass, setChangeConfirmPass] = useState("");
  const [changeMode, setChangeMode] = useState<"two_factor" | "passphrase">(
    securityStatus.protectionMode === "passphrase" ? "passphrase" : "two_factor",
  );
  const [generatedRecoveryKey, setGeneratedRecoveryKey] = useState<string | null>(null);
  const [copiedRecoveryKey, setCopiedRecoveryKey] = useState(false);
  const [protectionMode, setProtectionMode] = useState<"two_factor" | "passphrase">("two_factor");
  const [autoLockMins, setAutoLockMins] = useState(securityStatus.autoLockMinutes);
  const [archivePass, setArchivePass] = useState("");
  const [includeAttachmentsOnMd, setIncludeAttachmentsOnMd] = useState(false);
  const [capDestMode, setCapDestMode] = useState<"new" | "current">("new");
  const [capNewSpaceName, setCapNewSpaceName] = useState(t("settings.capacities.newSpaceDefault"));
  const [capSkipBoilerplate, setCapSkipBoilerplate] = useState(true);
  const [capMergeWeblinkThumbs, setCapMergeWeblinkThumbs] = useState(true);
  const [capFetchWeblinkMetadata, setCapFetchWeblinkMetadata] = useState(true);
  const [capImportSource, setCapImportSource] = useState<"zip" | "folder" | null>(null);
  const capImporting = capImportSource !== null;
  const [weblinkAutoFetch, setWeblinkAutoFetch] = useState(() => isWeblinkAutoFetchEnabled());

  // Browser Clipper Native Messaging state
  const [clipperStatus, setClipperStatus] = useState<BrowserExtensionStatus | null>(null);
  const [clipperLoading, setClipperLoading] = useState(false);
  const [clipperBusy, setClipperBusy] = useState(false);
  const [clipperExtIdsText, setClipperExtIdsText] = useState("");
  const [clipperBrowsers, setClipperBrowsers] = useState<string[]>(["chrome", "edge"]);

  // Space Settings form
  const [spaceName, setSpaceName] = useState(bootstrap.activeSpace.name);
  const [spaceDesc, setSpaceDesc] = useState(bootstrap.activeSpace.description);
  const [spaceIcon, setSpaceIcon] = useState(bootstrap.activeSpace.icon);
  const [spaceColor, setSpaceColor] = useState(bootstrap.activeSpace.color);
  const [spaceIconPickerOpen, setSpaceIconPickerOpen] = useState(false);
  const [deleteSpaceModalOpen, setDeleteSpaceModalOpen] = useState(false);

  // Object Type Editor state
  const editingType: ObjectType | undefined =
    selectedTypeId && selectedTypeId !== "__new__"
      ? bootstrap.objectTypes.find((t) => t.id === selectedTypeId)
      : undefined;

  const [otName, setOtName] = useState("");
  const [otPlural, setOtPlural] = useState("");
  const [otDesc, setOtDesc] = useState("");
  const [otIcon, setOtIcon] = useState("layers");
  const [otColor, setOtColor] = useState("#2563EB");
  const [otLayout, setOtLayout] = useState<PageLayout>("standard");
  const [otProps, setOtProps] = useState<PropertyDefinition[]>([]);
  const [propOptionsDrafts, setPropOptionsDrafts] = useState<Record<string, string>>({});
  const [otUiCfg, setOtUiCfg] = useState<ObjectTypeUiConfig>(() => resolveObjectTypeUiConfig(null));
  const [otIconPickerOpen, setOtIconPickerOpen] = useState(false);
  const [otColorPickerOpen, setOtColorPickerOpen] = useState(false);
  const [pageAccordionOpen, setPageAccordionOpen] = useState(true);
  const [cardAccordionOpen, setCardAccordionOpen] = useState(false);
  const [confirmDeleteType, setConfirmDeleteType] = useState(false);

  // Quick Tag / Collection creation
  const [quickTagName, setQuickTagName] = useState("");
  const [quickTagColor, setQuickTagColor] = useState(COLOR_PALETTE[14].hex);
  const [quickColName, setQuickColName] = useState("");
  const [quickColColor, setQuickColColor] = useState(COLOR_PALETTE[11].hex);

  // Sync space form when active space updates
  useEffect(() => {
    setSpaceName(bootstrap.activeSpace.name);
    setSpaceDesc(bootstrap.activeSpace.description);
    setSpaceIcon(bootstrap.activeSpace.icon);
    setSpaceColor(bootstrap.activeSpace.color);
    setDeleteSpaceModalOpen(false);
  }, [bootstrap.activeSpace]);

  // Sync Object Type editor form when selection changes
  useEffect(() => {
    setConfirmDeleteType(false);
    setOtIconPickerOpen(false);
    setOtColorPickerOpen(false);
    setPropOptionsDrafts({});
    if (selectedTypeId === "__new__") {
      setOtName("");
      setOtPlural("");
      setOtDesc("");
      setOtIcon("layers");
      setOtColor("#2563EB");
      setOtLayout("standard");
      setOtProps([]);
      setOtUiCfg(resolveObjectTypeUiConfig(null));
    } else if (editingType) {
      setOtName(editingType.name);
      setOtPlural(editingType.pluralName);
      setOtDesc(editingType.description);
      setOtIcon(editingType.icon);
      setOtColor(editingType.color);
      setOtLayout(editingType.layout);
      setOtProps(editingType.propertiesSchema.map((p) => ({ ...p, options: [...p.options] })));
      setOtUiCfg(resolveObjectTypeUiConfig(editingType));
    }
  }, [selectedTypeId, editingType?.id]);

  // Escape closes Settings modal (unless nested delete confirmation modal is open)
  useEffect(() => {
    if (deleteSpaceModalOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, deleteSpaceModalOpen]);

  const refreshDiagnostics = useCallback(
    async (verifyHashes = false) => {
      const seq = ++diagSeqRef.current;
      setDiagLoading(true);
      try {
        const [h, snaps, sec] = await Promise.all([
          api.getVaultHealth(),
          api.listSnapshots(verifyHashes),
          api.getSecurityStatus(),
        ]);
        if (diagSeqRef.current !== seq) return;
        setHealth(h);
        setSnapshots(snaps);
        loadedBackupDiagRef.current = true;
        onSecurityUpdated(sec);
      } catch (e) {
        if (diagSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      } finally {
        if (diagSeqRef.current === seq) setDiagLoading(false);
      }
    },
    [onSecurityUpdated, onToast],
  );

  // Lazy-load heavy diagnostics (PRAGMA integrity_check + snapshot scan) only when Backup tab is opened
  useEffect(() => {
    if (section === "backup" && !loadedBackupDiagRef.current) {
      void refreshDiagnostics(false);
    } else if (section === "security") {
      let alive = true;
      api
        .getSecurityStatus()
        .then((sec) => {
          if (alive) onSecurityUpdated(sec);
        })
        .catch(() => {});
      return () => {
        alive = false;
      };
    } else if (section === "browser_clipper") {
      let alive = true;
      setClipperLoading(true);
      api
        .getBrowserExtensionStatus()
        .then((st) => {
          if (!alive) return;
          setClipperStatus(st);
          setClipperExtIdsText(st.allowedExtensionIds.join("\n"));
          const active = st.browsers.filter((b) => b.registered).map((b) => b.browser);
          if (active.length > 0) setClipperBrowsers(active);
        })
        .catch((err) => {
          if (alive) onToast(extractErrorMessage(err), "error");
        })
        .finally(() => {
          if (alive) setClipperLoading(false);
        });
      return () => {
        alive = false;
      };
    }
  }, [section, refreshDiagnostics, onSecurityUpdated, onToast]);

  // Handlers
  const handleSaveSpace = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!spaceName.trim()) return;
    setBusy(true);
    try {
      await api.updateSpace({
        id: bootstrap.activeSpace.id,
        name: spaceName.trim(),
        description: spaceDesc.trim(),
        icon: spaceIcon,
        color: spaceColor,
      });
      onBootstrapRefresh();
      onToast(t("settings.space.savedToast"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleSaveObjectType = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!otName.trim()) {
      onToast(t("settings.types.toast.nameRequired"), "error");
      return;
    }
    const finalizedProps = otProps.map((p) => {
      if (!(p.key in propOptionsDrafts)) return p;
      const options = propOptionsDrafts[p.key]
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      return { ...p, options };
    });
    setBusy(true);
    try {
      const saved = await api.upsertObjectType({
        id: editingType?.id ?? null,
        spaceId: bootstrap.activeSpace.id,
        name: otName.trim(),
        pluralName: otPlural.trim() || `${otName.trim()}s`,
        description: otDesc.trim(),
        icon: otIcon,
        color: otColor,
        layout: otLayout,
        propertiesSchema: finalizedProps,
        uiConfig: otUiCfg as unknown as Record<string, unknown>,
      });
      setPropOptionsDrafts({});
      saveObjectTypeUiConfig(saved.id, otUiCfg, saved.slug);
      onTypeUiConfigChanged();
      onBootstrapRefresh();
      setSelectedTypeId(saved.id);
      onToast(t("settings.types.toast.saved", { name: typeName(saved) }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteObjectType = async () => {
    if (!editingType) return;
    setBusy(true);
    try {
      await api.deleteObjectType(bootstrap.activeSpace.id, editingType.id);
      onBootstrapRefresh();
      setSelectedTypeId(null);
      setConfirmDeleteType(false);
      onToast(t("settings.types.toast.deleted", { name: typeName(editingType) }), "info");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleEnablePassphrase = async (e: React.FormEvent) => {
    e.preventDefault();
    if (newPass.length < 8) {
      onToast(t("settings.security.toast.minLength"), "error");
      return;
    }
    if (newPass !== confirmPass) {
      onToast(t("settings.security.toast.mismatch"), "error");
      return;
    }
    setBusy(true);
    try {
      const sec = await api.enablePassphrase(newPass, autoLockMins, protectionMode);
      onSecurityUpdated(sec);
      setNewPass("");
      setConfirmPass("");
      onToast(
        protectionMode === "two_factor"
          ? t("settings.security.toast.enabled2fa")
          : t("settings.security.toast.enabledPass"),
        "success",
      );
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleDisablePassphrase = async (e: React.FormEvent) => {
    e.preventDefault();
    let confirmDeclassify = false;
    if (securityStatus.confidentialObjectCount > 0) {
      confirmDeclassify = window.confirm(
        `機密オブジェクトが ${securityStatus.confidentialObjectCount} 件存在します。パスフレーズを解除すると機密オブジェクトは通常領域へ降格されます。続行しますか？`,
      );
      if (!confirmDeclassify) return;
    }
    setBusy(true);
    try {
      const sec = await api.disablePassphrase(disablePass, confirmDeclassify);
      onSecurityUpdated(sec);
      setDisablePass("");
      onToast(t("settings.security.toast.disabled"), "info");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleChangePassphrase = async (e: React.FormEvent) => {
    e.preventDefault();
    if (changeNewPass.length < 8) {
      onToast(t("settings.security.toast.minLength"), "error");
      return;
    }
    if (changeNewPass !== changeConfirmPass) {
      onToast(t("settings.security.toast.mismatch"), "error");
      return;
    }
    setBusy(true);
    try {
      const sec = await api.changePassphrase(
        changeCurPass,
        changeNewPass,
        autoLockMins,
        changeMode,
      );
      onSecurityUpdated(sec);
      setChangeCurPass("");
      setChangeNewPass("");
      setChangeConfirmPass("");
      onToast(t("settings.security.toast.changed"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleGenerateRecoveryKey = async () => {
    setBusy(true);
    try {
      const key = await api.generateRecoveryKey();
      setGeneratedRecoveryKey(key);
      setCopiedRecoveryKey(false);
      const sec = await api.getSecurityStatus();
      onSecurityUpdated(sec);
      onToast(t("settings.security.toast.recoveryGenerated"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleCreateSnapshot = async () => {
    setBusy(true);
    try {
      const snap = await api.createSnapshot("manual");
      await refreshDiagnostics();
      onToast(t("settings.backup.toast.snapshotCreated", { filename: snap.filename }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleRestoreSnapshot = async (filename: string) => {
    setBusy(true);
    try {
      await api.restoreSnapshot(filename);
      await refreshDiagnostics();
      onVaultRestored();
      onToast(t("settings.backup.toast.snapshotRestored"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleExportEncrypted = async () => {
    if (archivePass.length < 12) {
      onToast(t("settings.backup.toast.gcapMinLen"), "error");
      return;
    }
    setBusy(true);
    try {
      const dest = await api.exportEncryptedBackupDialog(archivePass);
      if (dest) {
        setArchivePass("");
        onToast(t("settings.backup.toast.gcapExported", { dest }), "success");
      }
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleImportEncrypted = async () => {
    if (!archivePass) {
      onToast(t("settings.backup.toast.gcapPassRequired"), "error");
      return;
    }
    setBusy(true);
    try {
      const ok = await api.importEncryptedBackupDialog(archivePass);
      if (ok) {
        setArchivePass("");
        onVaultRestored();
        onToast(t("settings.backup.toast.gcapRestored"), "success");
        onClose();
      }
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleExportMarkdown = async () => {
    setBusy(true);
    try {
      const count = await api.exportMarkdownDialog(
        bootstrap.activeSpace.id,
        includeAttachmentsOnMd,
      );
      if (count !== null) {
        onToast(t("settings.backup.toast.mdExported", { count }), "success");
      }
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handlePurgeOldSnapshotsAndGc = async () => {
    setBusy(true);
    try {
      const nextHealth = await api.purgeOldSnapshotsAndGc();
      setHealth(nextHealth);
      const snaps = await api.listSnapshots(false);
      setSnapshots(snaps);
      onToast(t("settings.backup.toast.purgedGc"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleImportMarkdownOrJson = async (mode: "file" | "folder") => {
    setBusy(true);
    try {
      const report = await api.importMarkdownOrJsonDialog(bootstrap.activeSpace.id, mode);
      if (report) {
        onBootstrapRefresh();
        await refreshDiagnostics();
        onToast(
          t("settings.backup.toast.imported", {
            objects: report.importedObjects,
            media: report.importedMedia,
            tags: report.createdTags ?? 0,
          }) +
            (report.skipped > 0
              ? t("settings.backup.toast.importedSkipped", { skipped: report.skipped })
              : ""),
          "success",
        );
      }
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleImportCapacities = async (sourceKind: "zip" | "folder") => {
    setBusy(true);
    setCapImportSource(sourceKind);
    try {
      await flushAllPendingSaves(2500);
      const report = await api.importCapacitiesDialog({
        spaceId: bootstrap.activeSpace.id,
        createNewSpace: capDestMode === "new",
        newSpaceName: capNewSpaceName.trim() || t("settings.capacities.newSpaceDefault"),
        sourceKind,
        skipBoilerplateAndEmptyLogs: capSkipBoilerplate,
        mergeWeblinkPreviewImages: capMergeWeblinkThumbs,
        fetchWeblinkMetadata: capFetchWeblinkMetadata,
      });
      if (!report) return;
      if (
        report.targetSpaceId &&
        report.targetSpaceId !== bootstrap.activeSpace.id &&
        onSwitchSpace
      ) {
        onSwitchSpace(report.targetSpaceId);
      } else {
        onBootstrapRefresh();
      }
      loadedBackupDiagRef.current = false;
      const skippedSuffix =
        report.skipped > 0
          ? t("settings.backup.toast.importedSkipped", {
              skipped: report.skipped,
            })
          : "";
      const enrichSuffix =
        report.weblinkEnrichQueued && report.weblinkEnrichQueued > 0
          ? t("settings.capacities.toast.weblinkEnrichSuffix", {
              count: report.weblinkEnrichQueued,
            })
          : "";
      onToast(
        t("settings.capacities.toast.imported", {
          objects: report.importedObjects,
          media: report.importedMedia,
          types: report.createdTypes ?? 0,
          tags: report.createdTags ?? 0,
          links: report.resolvedLinks ?? 0,
        }) +
          skippedSuffix +
          enrichSuffix,
        "success",
      );
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setCapImportSource(null);
      setBusy(false);
    }
  };

  const navGroups: {
    group: string;
    items: {
      id: SettingsSection;
      label: string;
      keywords: string;
      icon: React.ReactNode;
      badge?: { text: string; tone: "success" | "info" };
    }[];
  }[] = [
    {
      group: t("settings.group.general"),
      items: [
        {
          id: "appearance",
          label: t("settings.nav.appearance"),
          keywords: "theme dark light font inter yugothic biz ud color language english japanese locale 外観 テーマ フォント 游ゴシック ゴシック 言語 日本語 英語",
          icon: <Palette size={14} />,
        },
        {
          id: "editor",
          label: t("settings.nav.editor"),
          keywords: "spellcheck links weblink list エディタ",
          icon: <FileText size={14} />,
        },
        {
          id: "shortcuts",
          label: t("settings.nav.shortcuts"),
          keywords: "hotkey keys ショートカット",
          icon: <Keyboard size={14} />,
        },
      ],
    },
    {
      group: t("settings.group.space"),
      items: [
        {
          id: "space",
          label: t("settings.nav.space"),
          keywords: "space name rename icon delete remove danger スペース 削除 危険",
          icon: <Sparkles size={14} />,
        },
        {
          id: "object_types",
          label: t("settings.nav.objectTypes"),
          keywords: "schema properties layout page weblink template templates オブジェクト 設定 テンプレート ひな形",
          icon: <Layers size={14} />,
        },
        {
          id: "tags_collections",
          label: t("settings.nav.tagsCollections"),
          keywords: "tag collection label タグ コレクション",
          icon: <TagIcon size={14} />,
        },
      ],
    },
    {
      group: t("settings.group.securityData"),
      items: [
        {
          id: "sync",
          label: t("settings.nav.sync"),
          keywords: "cloud sync r2 cloudflare android mobile pair qr shamir e2ee クラウド 同期 スマホ ペアリング 復旧",
          icon: <Cloud size={14} />,
          badge: { text: t("settings.badge.e2ee"), tone: "success" },
        },
        {
          id: "cloudflare",
          label: t("settings.nav.cloudflare"),
          keywords: "cloudflare r2 workers graphql quota free tier monitor cpu billable brake 無料枠 使用量 容量 課金 保護 監視",
          icon: <Gauge size={14} />,
        },
        {
          id: "security",
          label: t("settings.nav.security"),
          keywords: "password passphrase aes argon2 encrypt セキュリティ 暗号化",
          icon: <ShieldCheck size={14} />,
          badge: securityStatus.passphraseEnabled
            ? { text: t("settings.badge.active"), tone: "success" }
            : { text: t("settings.badge.tip"), tone: "success" },
        },
        {
          id: "backup",
          label: t("settings.nav.backup"),
          keywords: "snapshot sqlite markdown json gcap export import backup restore バックアップ 復元 スナップショット エクスポート 入出力",
          icon: <DatabaseBackup size={14} />,
          badge: { text: t("settings.badge.local"), tone: "info" },
        },
        {
          id: "migration",
          label: t("settings.nav.migration"),
          keywords: "capacities migration import zip folder migrate 移行 インポート 取り込み キャパシティーズ",
          icon: <FolderInput size={14} />,
        },
        {
          id: "browser_clipper",
          label: t("settings.nav.browserClipper"),
          keywords: "browser extension chrome edge clipper weblink highlight native messaging ブラウザ 拡張 クリップ ハイライト",
          icon: <Globe size={14} />,
          badge: { text: t("settings.badge.local"), tone: "info" },
        },
      ],
    },
  ];

  const qLower = navQuery.trim().toLowerCase();
  const customTypes = bootstrap.objectTypes.filter((t) => !t.isBuiltin);
  const basicTypes = bootstrap.objectTypes.filter((t) => t.isBuiltin);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="settings-modal" onClick={(e) => e.stopPropagation()}>
        {/* Settings navigation */}
        <aside className="settings-sidebar">
          <div className="settings-search-wrap">
            <div className="search-input-wrap" style={{ minWidth: 0, width: "100%", height: 30 }}>
              <Search size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
              <input
                value={navQuery}
                onChange={(e) => setNavQuery(e.target.value)}
                placeholder={t("settings.searchPlaceholder")}
              />
              {navQuery && (
                <button className="icon-btn" style={{ width: 18, height: 18 }} onClick={() => setNavQuery("")}>
                  <X size={11} />
                </button>
              )}
            </div>
          </div>

          <div className="settings-nav-scroll">
            {navGroups.map((grp) => {
              const matched = grp.items.filter(
                (it) =>
                  !qLower ||
                  it.label.toLowerCase().includes(qLower) ||
                  it.keywords.toLowerCase().includes(qLower),
              );
              if (matched.length === 0) return null;
              return (
                <div key={grp.group}>
                  <div className="settings-nav-group">{grp.group}</div>
                  {matched.map((it) => {
                    const active = section === it.id;
                    return (
                      <button
                        key={it.id}
                        type="button"
                        className={`settings-nav-item ${active ? "active" : ""}`}
                        onClick={() => {
                          setSection(it.id);
                          if (it.id === "object_types") setSelectedTypeId(null);
                        }}
                      >
                        <span style={{ color: active ? "var(--text-primary)" : "var(--text-muted)", display: "inline-flex" }}>
                          {it.icon}
                        </span>
                        <span style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {it.label}
                        </span>
                        {it.badge && (
                          <span
                            className="badge-pill"
                            style={{
                              height: 18,
                              padding: "0 6px",
                              fontSize: 10.5,
                              background: it.badge.tone === "success" ? "var(--success-soft)" : "var(--bg-el)",
                              color: it.badge.tone === "success" ? "var(--success)" : "var(--text-secondary)",
                            }}
                          >
                            {it.badge.text}
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              );
            })}
          </div>

          <div className="settings-sidebar-footer">
            <div>Gapacities Local Studio</div>
            <div style={{ fontFamily: "var(--font-mono)", fontSize: 10.5 }}>v0.1.0 · SQLite Local</div>
            <div style={{ display: "flex", justifyContent: "center", gap: 10, marginTop: 4 }}>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                style={{ height: 22, fontSize: 11, padding: "0 6px" }}
                onClick={() => {
                  setSection("backup");
                  void refreshDiagnostics(false);
                }}
              >
                <HardDrive size={11} /> {t("settings.diagnostics")}
              </button>
            </div>
          </div>
        </aside>

        {/* Right Scrollable Settings Content Pane */}
        <div className="settings-content-wrap">
          <button className="icon-btn settings-close-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={16} />
          </button>

          <div className="settings-content-scroll">
            {/* ==================== APPEARANCE & LANGUAGE ==================== */}
            {section === "appearance" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#E11D48")}>
                    <Palette size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.appearance.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.appearance.desc")}
                    </p>
                  </div>
                </div>

                {/* Language Picker (English / Japanese) */}
                <div className="settings-section">
                  <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 600, fontSize: 13.5 }}>
                    <Languages size={15} style={{ color: "var(--text-muted)" }} />
                    <span>{t("settings.appearance.languageTitle")}</span>
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2, marginBottom: 12 }}>
                    {t("settings.appearance.languageDesc")}
                  </div>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(2, minmax(0, 220px))", gap: 10 }}>
                    {(
                      [
                        { id: "en" as Language, title: "English", sub: "English", badge: "EN" },
                        { id: "ja" as Language, title: "Japanese", sub: "日本語", badge: "JA" },
                      ] as const
                    ).map((opt) => {
                      const active = lang === opt.id;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => {
                            if (lang !== opt.id) {
                              setLang(opt.id);
                              onToast(translate(opt.id, "app.toast.languageSwitched"), "info");
                            }
                          }}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 10,
                            padding: "11px 12px",
                            borderRadius: "var(--radius-md)",
                            border: active ? "1.5px solid var(--text-primary)" : "1px solid var(--border-base)",
                            background: active ? "var(--bg-el-subtle)" : "var(--bg-front)",
                            cursor: "pointer",
                            textAlign: "left",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                            <span
                              className="badge-pill"
                              style={{
                                height: 24,
                                minWidth: 28,
                                justifyContent: "center",
                                fontFamily: "var(--font-mono)",
                                fontWeight: 700,
                                fontSize: 11,
                                background: active ? "var(--text-primary)" : "var(--bg-el)",
                                color: active ? "var(--bg-base)" : "var(--text-secondary)",
                              }}
                            >
                              {opt.badge}
                            </span>
                            <div>
                              <div style={{ fontSize: 13, fontWeight: 600, color: "var(--text-primary)" }}>
                                {opt.title}
                              </div>
                              <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>{opt.sub}</div>
                            </div>
                          </div>
                          {active && <Check size={14} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
                        </button>
                      );
                    })}
                  </div>
                </div>

                {/* Light Themes */}
                <div className="settings-section">
                  <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.appearance.lightThemeTitle")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                    {t("settings.appearance.lightThemeDesc")}
                  </div>
                  <div className="theme-preview-grid">
                    <button
                      type="button"
                      className={`theme-preview-card ${theme === "light" ? "active" : ""}`}
                      onClick={() => onChangeTheme("light")}
                    >
                      <div className="theme-preview-canvas" style={{ background: "#ffffff", color: "#1a1a1c" }}>
                        <span style={{ fontWeight: 700, fontSize: 13 }}>Abc</span>
                        <div style={{ display: "flex", gap: 4 }}>
                          <span style={{ width: 26, height: 5, borderRadius: 2, background: "#e5e4e2" }} />
                          <span style={{ width: 42, height: 5, borderRadius: 2, background: "#f2f1ef" }} />
                        </div>
                      </div>
                      <div className="theme-preview-label">{t("settings.appearance.themeLight")}</div>
                    </button>

                    <button
                      type="button"
                      className={`theme-preview-card ${theme === "light-dimmed" ? "active" : ""}`}
                      onClick={() => onChangeTheme("light-dimmed")}
                    >
                      <div className="theme-preview-canvas" style={{ background: "#f7f6f4", color: "#1a1a1c" }}>
                        <span style={{ fontWeight: 700, fontSize: 13 }}>Abc</span>
                        <div style={{ display: "flex", gap: 4 }}>
                          <span style={{ width: 26, height: 5, borderRadius: 2, background: "#dedcd9" }} />
                          <span style={{ width: 42, height: 5, borderRadius: 2, background: "#eae8e5" }} />
                        </div>
                      </div>
                      <div className="theme-preview-label">{t("settings.appearance.themeLightDimmed")}</div>
                    </button>
                  </div>
                </div>

                {/* Dark Themes */}
                <div className="settings-section">
                  <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.appearance.darkThemeTitle")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                    {t("settings.appearance.darkThemeDesc")}
                  </div>
                  <div className="theme-preview-grid">
                    <button
                      type="button"
                      className={`theme-preview-card ${theme === "dark" ? "active" : ""}`}
                      onClick={() => onChangeTheme("dark")}
                    >
                      <div className="theme-preview-canvas" style={{ background: "#141416", color: "#eeeeec" }}>
                        <span style={{ fontWeight: 700, fontSize: 13 }}>Abc</span>
                        <div style={{ display: "flex", gap: 4 }}>
                          <span style={{ width: 26, height: 5, borderRadius: 2, background: "#2e2e32" }} />
                          <span style={{ width: 42, height: 5, borderRadius: 2, background: "#232327" }} />
                        </div>
                      </div>
                      <div className="theme-preview-label">{t("settings.appearance.themeDark")}</div>
                    </button>

                    <button
                      type="button"
                      className={`theme-preview-card ${theme === "dark-dimmed" ? "active" : ""}`}
                      onClick={() => onChangeTheme("dark-dimmed")}
                    >
                      <div className="theme-preview-canvas" style={{ background: "#222225", color: "#e4e3e2" }}>
                        <span style={{ fontWeight: 700, fontSize: 13 }}>Abc</span>
                        <div style={{ display: "flex", gap: 4 }}>
                          <span style={{ width: 26, height: 5, borderRadius: 2, background: "#3f3f44" }} />
                          <span style={{ width: 42, height: 5, borderRadius: 2, background: "#323236" }} />
                        </div>
                      </div>
                      <div className="theme-preview-label">{t("settings.appearance.themeDarkDimmed")}</div>
                    </button>
                  </div>
                </div>

                {/* UI Font */}
                <div className="settings-section">
                  <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.appearance.uiFontTitle")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2, marginBottom: 12 }}>
                    {t("settings.appearance.uiFontDesc")}
                  </div>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(2, 1fr)", gap: 10, maxWidth: 480 }}>
                    {(
                      [
                        {
                          id: "modern",
                          title: t("settings.appearance.uiFontModernTitle"),
                          sub: t("settings.appearance.uiFontModernSub"),
                          font: UI_FONT_STACKS.modern,
                        },
                        {
                          id: "ud",
                          title: t("settings.appearance.uiFontUdTitle"),
                          sub: t("settings.appearance.uiFontUdSub"),
                          font: UI_FONT_STACKS.ud,
                        },
                      ] as const
                    ).map((f) => (
                      <button
                        key={f.id}
                        type="button"
                        onClick={() => onChangeUiFontPreset(f.id)}
                        style={{
                          padding: "12px 12px",
                          borderRadius: "var(--radius-md)",
                          border: uiFontPreset === f.id ? "1.5px solid var(--text-primary)" : "1px solid var(--border-base)",
                          background: uiFontPreset === f.id ? "var(--bg-el-subtle)" : "var(--bg-front)",
                          cursor: "pointer",
                          textAlign: "left",
                        }}
                      >
                        <div style={{ fontFamily: f.font, fontSize: 17, fontWeight: 650, marginBottom: 4 }}>
                          Aa あア漢字
                        </div>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>{f.title}</div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)" }}>{f.sub}</div>
                      </button>
                    ))}
                  </div>
                </div>

                {/* Typography & Font Size */}
                <div className="settings-section">
                  <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.appearance.typographyTitle")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2, marginBottom: 12 }}>
                    {t("settings.appearance.typographyDesc")}
                  </div>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(3, 1fr)", gap: 10, maxWidth: 480, marginBottom: 18 }}>
                    {(
                      [
                        { id: "sans", title: "Sans", sub: t("settings.appearance.fontSansSub"), font: "var(--font-sans)" },
                        { id: "serif", title: "Serif", sub: t("settings.appearance.fontSerifSub"), font: '"Georgia", "BIZ UDPMincho", serif' },
                        { id: "mono", title: "Mono", sub: t("settings.appearance.fontMonoSub"), font: "var(--font-mono)" },
                      ] as const
                    ).map((f) => (
                      <button
                        key={f.id}
                        type="button"
                        onClick={() => onChangeFontPreset(f.id)}
                        style={{
                          padding: "12px 10px",
                          borderRadius: "var(--radius-md)",
                          border: fontPreset === f.id ? "1.5px solid var(--text-primary)" : "1px solid var(--border-base)",
                          background: fontPreset === f.id ? "var(--bg-el-subtle)" : "var(--bg-front)",
                          cursor: "pointer",
                          textAlign: "left",
                        }}
                      >
                        <div style={{ fontFamily: f.font, fontSize: 18, fontWeight: 700, marginBottom: 4 }}>Aa あ</div>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>{f.title}</div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)" }}>{f.sub}</div>
                      </button>
                    ))}
                  </div>

                  <div style={{ display: "flex", alignItems: "center", gap: 14 }}>
                    <span style={{ fontSize: 13, fontWeight: 500, minWidth: 165 }}>
                      {t("settings.appearance.editorFontSize", { size: editorFontSize })}
                    </span>
                    <input
                      type="range"
                      min={13}
                      max={19}
                      value={editorFontSize}
                      onChange={(e) => onChangeEditorFontSize(Number(e.target.value))}
                      style={{ width: 200, accentColor: "var(--text-primary)" }}
                    />
                  </div>
                </div>

                {/* Home & Activity Heatmap Preferences */}
                <div className="settings-section">
                  <div style={{ fontWeight: 600, fontSize: 13.5 }}>
                    {t("settings.appearance.homeTitle")}
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2, marginBottom: 14 }}>
                    {t("settings.appearance.homeDesc")}
                  </div>

                  {/* Startup View */}
                  <div style={{ fontSize: 12.5, fontWeight: 600, marginBottom: 8 }}>
                    {t("settings.appearance.startupViewTitle")}
                  </div>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", gap: 10, maxWidth: 540, marginBottom: 18 }}>
                    {(
                      [
                        {
                          id: "home" as StartupView,
                          title: t("settings.appearance.startupHome"),
                          sub: t("settings.appearance.startupHomeSub"),
                        },
                        {
                          id: "today" as StartupView,
                          title: t("settings.appearance.startupToday"),
                          sub: t("settings.appearance.startupTodaySub"),
                        },
                        {
                          id: "pinned" as StartupView,
                          title: t("settings.appearance.startupPinned"),
                          sub: t("settings.appearance.startupPinnedSub"),
                        },
                      ] as const
                    ).map((opt) => {
                      const active = homePrefs.startupView === opt.id;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => onChangeHomePrefs({ startupView: opt.id })}
                          style={{
                            padding: "10px 11px",
                            borderRadius: "var(--radius-md)",
                            border: active ? "1.5px solid var(--text-primary)" : "1px solid var(--border-base)",
                            background: active ? "var(--bg-el-subtle)" : "var(--bg-front)",
                            cursor: "pointer",
                            textAlign: "left",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <span style={{ fontSize: 12.5, fontWeight: 600 }}>{opt.title}</span>
                            {active && <Check size={13} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 3 }}>
                            {opt.sub}
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  {/* Heatmap Accent Color (Default: Purple) */}
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", maxWidth: 540, marginBottom: 8 }}>
                    <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                      {t("settings.appearance.heatmapColorTitle")}
                    </span>
                    <div
                      className="settings-hm-preview"
                      data-hm-color={homePrefs.heatmapColor}
                      aria-hidden="true"
                    >
                      {([0, 1, 2, 3, 4] as const).map((lvl) => (
                        <span key={lvl} className={`hm-legend-swatch hm-level-${lvl}`} />
                      ))}
                    </div>
                  </div>
                  <div className="settings-hm-color-grid">
                    {HEATMAP_COLOR_OPTIONS.map((opt) => {
                      const active = homePrefs.heatmapColor === opt.id;
                      const label = colorLabel(opt.colorKey, opt.id);
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          className={`home-hm-swatch-btn ${active ? "selected" : ""}`}
                          onClick={() => onChangeHomePrefs({ heatmapColor: opt.id })}
                          title={label}
                        >
                          <span
                            className="home-hm-swatch-circle"
                            style={{ background: opt.hex }}
                          >
                            {active && <Check size={11} color="#fff" strokeWidth={2.75} />}
                          </span>
                          <span className="home-hm-swatch-label">{label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              </div>
            )}

            {/* ==================== EDITOR PREFERENCES ==================== */}
            {section === "editor" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#2563EB")}>
                    <FileText size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.editor.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.editor.desc")}
                    </p>
                  </div>
                </div>

                <div className="settings-row">
                  <div>
                    <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.editor.disableSpellcheckTitle")}</div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                      {t("settings.editor.disableSpellcheckDesc")}
                    </div>
                  </div>
                  <button
                    type="button"
                    className={`toggle-switch ${editorPrefs.disableSpellcheck ? "on" : ""}`}
                    onClick={() =>
                      onChangeEditorPrefs({ ...editorPrefs, disableSpellcheck: !editorPrefs.disableSpellcheck })
                    }
                  />
                </div>

                <div className="settings-row">
                  <div>
                    <div style={{ fontWeight: 600, fontSize: 13.5 }}>
                      {t("settings.editor.inlineTypeIconTitle")}
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                      {t("settings.editor.inlineTypeIconDescBefore")}
                      <code>{t("settings.editor.inlineTypeIconDescCode")}</code>
                      {t("settings.editor.inlineTypeIconDescAfter")}
                    </div>
                  </div>
                  <button
                    type="button"
                    className={`toggle-switch ${editorPrefs.showInlineTypeIcons ? "on" : ""}`}
                    onClick={() =>
                      onChangeEditorPrefs({ ...editorPrefs, showInlineTypeIcons: !editorPrefs.showInlineTypeIcons })
                    }
                  />
                </div>

                <div className="settings-row">
                  <div>
                    <div style={{ fontWeight: 600, fontSize: 13.5 }}>
                      {t("settings.editor.disableAutoNumberTitle")}
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                      {t("settings.editor.disableAutoNumberDescBefore")}
                      <code>1. </code>
                      {t("settings.editor.disableAutoNumberDescAfter")}
                    </div>
                  </div>
                  <button
                    type="button"
                    className={`toggle-switch ${editorPrefs.disableAutoNumberedLists ? "on" : ""}`}
                    onClick={() =>
                      onChangeEditorPrefs({
                        ...editorPrefs,
                        disableAutoNumberedLists: !editorPrefs.disableAutoNumberedLists,
                      })
                    }
                  />
                </div>

                <div className="settings-row">
                  <div>
                    <div style={{ fontWeight: 600, fontSize: 13.5 }}>
                      {t("settings.editor.weblinkAutoFetchTitle")}
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                      {t("settings.editor.weblinkAutoFetchDesc")}
                    </div>
                  </div>
                  <button
                    type="button"
                    className={`toggle-switch ${weblinkAutoFetch ? "on" : ""}`}
                    onClick={() => {
                      const next = !weblinkAutoFetch;
                      setWeblinkAutoFetch(next);
                      setWeblinkAutoFetchEnabled(next);
                      api.setAppSetting("weblinkAutoFetch", next).catch(() => {});
                      onToast(
                        next
                          ? t("settings.editor.weblinkAutoFetchOnToast")
                          : t("settings.editor.weblinkAutoFetchOffToast"),
                        "info",
                      );
                    }}
                  />
                </div>

                <div className="settings-row">
                  <div>
                    <div style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.editor.backlinksTitle")}</div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                      {t("settings.editor.backlinksDesc")}
                    </div>
                    <div className="segmented" style={{ marginTop: 10 }}>
                      <button
                        type="button"
                        className={`seg-btn ${!editorPrefs.compactBacklinks ? "active" : ""}`}
                        onClick={() => onChangeEditorPrefs({ ...editorPrefs, compactBacklinks: false })}
                      >
                        {t("settings.editor.backlinksFull")}
                      </button>
                      <button
                        type="button"
                        className={`seg-btn ${editorPrefs.compactBacklinks ? "active" : ""}`}
                        onClick={() => onChangeEditorPrefs({ ...editorPrefs, compactBacklinks: true })}
                      >
                        {t("settings.editor.backlinksCompact")}
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            )}

            {/* ==================== KEYBOARD SHORTCUTS ==================== */}
            {section === "shortcuts" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#64748B")}>
                    <Keyboard size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.shortcuts.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.shortcuts.desc")}
                    </p>
                  </div>
                </div>

                {[
                  ["Ctrl + K / Ctrl + P", t("shortcuts.item.cmdPalette")],
                  ["Ctrl + U", t("shortcuts.item.quickCreate")],
                  ["Ctrl + T / Ctrl + W", t("shortcuts.item.tabs")],
                  ["Alt + ← / Alt + →", t("shortcuts.item.history")],
                  ["Ctrl + Click", t("shortcuts.item.ctrlClick")],
                  ["Shift + Click", t("shortcuts.item.shiftClick")],
                  ["Ctrl + \\", t("shortcuts.item.sidebar")],
                  ["/", t("shortcuts.item.slash")],
                  ["@ / [[", t("shortcuts.item.mention")],
                  ["#", t("shortcuts.item.tag")],
                  ["Ctrl + Z / Ctrl + Shift + Z", t("shortcuts.item.undo")],
                  ["Ctrl + B / I / E", t("shortcuts.item.format")],
                  ["Ctrl + ,", t("shortcuts.item.settings")],
                ].map(([k, desc]) => (
                  <div
                    key={k}
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 12,
                      padding: "9px 0",
                      borderBottom: "1px solid var(--border-subtle)",
                      fontSize: 13,
                    }}
                  >
                    <span style={{ color: "var(--text-secondary)" }}>{desc}</span>
                    <span className="kbd" style={{ flexShrink: 0 }}>{k}</span>
                  </div>
                ))}
              </div>
            )}

            {/* ==================== SPACE SETTINGS ==================== */}
            {section === "space" && (
              <div>
                <form onSubmit={handleSaveSpace}>
                  <div className="settings-pane-header">
                    <div className="settings-pane-icon" style={getTypeBadgeStyle(spaceColor)}>
                      <StudioIcon name={spaceIcon} size={20} color={spaceColor} />
                    </div>
                    <div>
                      <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.space.title")}</h2>
                      <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                        {t("settings.space.desc")}
                      </p>
                    </div>
                  </div>

                  <div style={{ display: "flex", alignItems: "flex-end", gap: 10, marginBottom: 14, position: "relative" }}>
                    <div>
                      <label style={{ display: "block", fontSize: 12, color: "var(--text-muted)", marginBottom: 5 }}>
                        {t("settings.space.icon")}
                      </label>
                      <button
                        type="button"
                        className="btn"
                        style={{ width: 38, height: 34, padding: 0 }}
                        onClick={() => setSpaceIconPickerOpen((v) => !v)}
                      >
                        <StudioIcon name={spaceIcon} size={17} color={spaceColor} />
                      </button>
                      {spaceIconPickerOpen && (
                        <>
                          <div className="popover-backdrop" onClick={() => setSpaceIconPickerOpen(false)} />
                          <div className="floating-popover" style={{ top: 64, left: 0, width: 268 }}>
                            <div style={{ display: "flex", flexWrap: "wrap", gap: 4, padding: 4 }}>
                              {AVAILABLE_ICONS.map((ic) => (
                                <button
                                  key={ic}
                                  type="button"
                                  className={`icon-btn ${spaceIcon === ic ? "active" : ""}`}
                                  onClick={() => {
                                    setSpaceIcon(ic);
                                    setSpaceIconPickerOpen(false);
                                  }}
                                >
                                  <StudioIcon name={ic} size={15} color={spaceColor} />
                                </button>
                              ))}
                            </div>
                          </div>
                        </>
                      )}
                    </div>
                    <div className="form-field" style={{ flex: 1, marginBottom: 0 }}>
                      <label>{t("settings.space.name")}</label>
                      <input
                        className="form-input"
                        value={spaceName}
                        onChange={(e) => setSpaceName(e.target.value)}
                        required
                      />
                    </div>
                  </div>

                  <div className="form-field">
                    <label>{t("settings.space.description")}</label>
                    <input
                      className="form-input"
                      value={spaceDesc}
                      onChange={(e) => setSpaceDesc(e.target.value)}
                      placeholder={t("settings.space.descriptionPlaceholder")}
                    />
                  </div>

                  <div className="form-field">
                    <label>{t("settings.space.color")}</label>
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 7, paddingTop: 4 }}>
                      {COLOR_PALETTE.map((c) => (
                        <button
                          key={c.key}
                          type="button"
                          title={colorLabel(c.key, c.label)}
                          onClick={() => setSpaceColor(c.hex)}
                          style={{
                            width: 22,
                            height: 22,
                            borderRadius: 6,
                            background: c.hex,
                            border: spaceColor.toLowerCase() === c.hex.toLowerCase() ? "2px solid var(--text-primary)" : "1px solid transparent",
                            cursor: "pointer",
                          }}
                        />
                      ))}
                    </div>
                  </div>

                  <div style={{ marginTop: 18 }}>
                    <button type="submit" className="btn btn-primary" disabled={busy}>
                      <Check size={14} /> {t("settings.space.saveBtn")}
                    </button>
                  </div>
                </form>

                {/* GitHub-style Danger Zone */}
                <div className="danger-zone-section">
                  <div className="danger-zone-heading">
                    <AlertTriangle size={14} />
                    <span>{t("settings.space.dangerTitle")}</span>
                  </div>
                  <div className="danger-zone-card">
                    <div className="danger-zone-row">
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div style={{ fontWeight: 650, fontSize: 13.5, color: "var(--text-primary)" }}>
                          {t("settings.space.deleteHeading")}
                        </div>
                        <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 3, lineHeight: 1.5 }}>
                          {t("settings.space.deleteDesc")}
                        </div>
                        {bootstrap.spaces.length <= 1 && (
                          <div className="danger-zone-note">
                            {t("settings.space.cannotDeleteLast")}
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        className="btn btn-danger btn-sm"
                        style={{ flexShrink: 0 }}
                        disabled={busy || bootstrap.spaces.length <= 1}
                        onClick={() => setDeleteSpaceModalOpen(true)}
                      >
                        <Trash2 size={13} /> {t("settings.space.deleteBtn")}
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            )}

            {/* ==================== OBJECT TYPES HUB & DETAIL STUDIO ==================== */}
            {section === "object_types" && !selectedTypeId && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#D97706")}>
                    <Layers size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.types.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.types.desc")}
                    </p>
                  </div>
                </div>

                <div style={{ marginBottom: 24 }}>
                  <div style={{ fontSize: 13, fontWeight: 600, color: "var(--text-primary)" }}>
                    {t("settings.types.customHeading")}
                  </div>
                  <div className="type-hub-grid">
                    {customTypes.map((ot) => (
                      <button
                        key={ot.id}
                        type="button"
                        className="type-hub-card"
                        onClick={() => setSelectedTypeId(ot.id)}
                      >
                        <span
                          className="type-icon-pill"
                          style={{ width: 32, height: 32, borderRadius: 8, ...getTypeBadgeStyle(ot.color) }}
                        >
                          <StudioIcon name={ot.icon} size={16} color={ot.color} />
                        </span>
                        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", maxWidth: "100%" }}>
                          {typePlural(ot)}
                        </span>
                      </button>
                    ))}
                    <button
                      type="button"
                      className="type-hub-card create"
                      onClick={() => setSelectedTypeId("__new__")}
                    >
                      <Plus size={18} />
                      <span>{t("common.create")}</span>
                    </button>
                  </div>
                </div>

                <div>
                  <div style={{ fontSize: 13, fontWeight: 600, color: "var(--text-primary)" }}>
                    {t("settings.types.basicHeading")}
                  </div>
                  <div className="type-hub-grid">
                    {basicTypes.map((ot) => (
                      <button
                        key={ot.id}
                        type="button"
                        className="type-hub-card"
                        onClick={() => setSelectedTypeId(ot.id)}
                      >
                        <span
                          className="type-icon-pill"
                          style={{ width: 32, height: 32, borderRadius: 8, ...getTypeBadgeStyle(ot.color) }}
                        >
                          <StudioIcon name={ot.icon} size={16} color={ot.color} />
                        </span>
                        <span>{typeName(ot)}</span>
                      </button>
                    ))}
                  </div>
                </div>
              </div>
            )}

            {/* ==================== OBJECT TYPE DETAIL CONFIGURATION ==================== */}
            {section === "object_types" && selectedTypeId && (
              <form onSubmit={handleSaveObjectType}>
                {/* Breadcrumb Header: Object Types / <TypeName> */}
                <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 18 }}>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    style={{ padding: "0 7px", height: 26, color: "var(--text-secondary)" }}
                    onClick={() => setSelectedTypeId(null)}
                  >
                    <Layers size={13} /> {t("settings.types.breadcrumb")}
                  </button>
                  <ChevronRight size={13} style={{ color: "var(--text-muted)" }} />
                  <span style={{ fontSize: 13.5, fontWeight: 600, color: "var(--text-primary)" }}>
                    {editingType ? typePlural(editingType) : t("settings.types.newType")}
                  </span>
                </div>

                {/* Identity Header (Icon + Name + Plural + Color + Description) */}
                <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 14 }}>
                  <span
                    className="type-icon-pill"
                    style={{ width: 26, height: 26, borderRadius: 6, ...getTypeBadgeStyle(otColor) }}
                  >
                    <StudioIcon name={otIcon} size={14} color={otColor} />
                  </span>
                  <span style={{ fontWeight: 650, fontSize: 15 }}>
                    {editingType && otName === editingType.name
                      ? typeName(editingType)
                      : otName || t("settings.types.newType")}
                  </span>
                  {editingType && (
                    <span className="badge-pill" style={{ background: "var(--bg-el-subtle)", color: "var(--text-muted)" }}>
                      {t("settings.types.objectCount", { count: editingType.objectCount })}
                    </span>
                  )}
                </div>

                <div style={{ display: "grid", gridTemplateColumns: "auto 1fr 1fr", gap: 10, marginBottom: 12, position: "relative" }}>
                  <div>
                    <label style={{ display: "block", fontSize: 11.5, color: "var(--text-muted)", marginBottom: 5 }}>
                      {t("settings.space.icon")}
                    </label>
                    <button
                      type="button"
                      className="btn"
                      style={{ width: 38, height: 32, padding: 0 }}
                      onClick={() => {
                        setOtIconPickerOpen((v) => !v);
                        setOtColorPickerOpen(false);
                      }}
                    >
                      <StudioIcon name={otIcon} size={16} color={otColor} />
                    </button>
                    {otIconPickerOpen && (
                      <>
                        <div className="popover-backdrop" onClick={() => setOtIconPickerOpen(false)} />
                        <div className="floating-popover" style={{ top: 58, left: 0, width: 268 }}>
                          <div style={{ display: "flex", flexWrap: "wrap", gap: 4, padding: 4 }}>
                            {AVAILABLE_ICONS.map((ic) => (
                              <button
                                key={ic}
                                type="button"
                                className={`icon-btn ${otIcon === ic ? "active" : ""}`}
                                onClick={() => {
                                  setOtIcon(ic);
                                  setOtIconPickerOpen(false);
                                }}
                              >
                                <StudioIcon name={ic} size={15} color={otColor} />
                              </button>
                            ))}
                          </div>
                        </div>
                      </>
                    )}
                  </div>

                  <div className="form-field" style={{ marginBottom: 0 }}>
                    <label>{t("settings.space.name")}</label>
                    <input
                      className="form-input"
                      value={otName}
                      onChange={(e) => setOtName(e.target.value)}
                      placeholder={t("settings.types.namePlaceholder")}
                      required
                    />
                  </div>
                  <div className="form-field" style={{ marginBottom: 0 }}>
                    <label>{t("settings.types.pluralName")}</label>
                    <input
                      className="form-input"
                      value={otPlural}
                      onChange={(e) => setOtPlural(e.target.value)}
                      placeholder={t("settings.types.pluralPlaceholder")}
                      required
                    />
                  </div>
                </div>

                <div style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: 10, marginBottom: 20, position: "relative" }}>
                  <div>
                    <label style={{ display: "block", fontSize: 11.5, color: "var(--text-muted)", marginBottom: 5 }}>
                      {t("settings.space.color")}
                    </label>
                    <button
                      type="button"
                      className="btn"
                      style={{ width: 38, height: 32, padding: 0, ...getTypeBadgeStyle(otColor) }}
                      onClick={() => {
                        setOtColorPickerOpen((v) => !v);
                        setOtIconPickerOpen(false);
                      }}
                    >
                      <span style={{ width: 14, height: 14, borderRadius: 4, background: otColor, display: "inline-block" }} />
                    </button>
                    {otColorPickerOpen && (
                      <>
                        <div className="popover-backdrop" onClick={() => setOtColorPickerOpen(false)} />
                        <div className="floating-popover" style={{ top: 58, left: 0, width: 220 }}>
                          <div className="popover-heading">{t("settings.types.colorsHeading")}</div>
                          <div style={{ display: "grid", gridTemplateColumns: "repeat(6, 1fr)", gap: 6, padding: 6 }}>
                            {COLOR_PALETTE.map((c) => (
                              <button
                                key={c.key}
                                type="button"
                                title={colorLabel(c.key, c.label)}
                                onClick={() => {
                                  setOtColor(c.hex);
                                  setOtColorPickerOpen(false);
                                }}
                                style={{
                                  width: 24,
                                  height: 24,
                                  borderRadius: 6,
                                  background: c.hex,
                                  border: otColor.toLowerCase() === c.hex.toLowerCase() ? "2px solid var(--text-primary)" : "none",
                                  cursor: "pointer",
                                }}
                              />
                            ))}
                          </div>
                        </div>
                      </>
                    )}
                  </div>
                  <div className="form-field" style={{ marginBottom: 0 }}>
                    <label>{t("settings.space.description")}</label>
                    <input
                      className="form-input"
                      value={otDesc}
                      onChange={(e) => setOtDesc(e.target.value)}
                      placeholder={t("settings.types.descPlaceholder")}
                    />
                  </div>
                </div>

                {/* Properties and add-property controls */}
                <div className="settings-section">
                  <div style={{ fontWeight: 650, fontSize: 14, marginBottom: 3 }}>{t("settings.types.propertiesHeading")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginBottom: 12 }}>
                    {t("settings.types.propertiesDesc")}
                  </div>

                  {/* Built-in system rows */}
                  <div
                    style={{
                      border: "1px solid var(--border-base)",
                      borderRadius: "var(--radius-md)",
                      overflow: "hidden",
                      marginBottom: 10,
                    }}
                  >
                    {[
                      { icon: <Type size={13} />, name: t("settings.types.coreTitle"), tag: t("settings.types.coreTag") },
                      { icon: <TagIcon size={13} />, name: t("settings.types.coreTags"), tag: t("settings.types.coreMultiTag") },
                      { icon: <FileText size={13} />, name: t("settings.types.coreContent"), tag: t("settings.types.coreBlocks") },
                    ].map((row, idx) => (
                      <div
                        key={row.name}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          padding: "8px 12px",
                          background: "var(--bg-front)",
                          borderTop: idx > 0 ? "1px solid var(--border-subtle)" : "none",
                          fontSize: 13,
                        }}
                      >
                        <span style={{ display: "inline-flex", alignItems: "center", gap: 8, color: "var(--text-secondary)" }}>
                          <span style={{ color: "var(--text-muted)", display: "inline-flex" }}>{row.icon}</span>
                          {row.name}
                        </span>
                        <span className="badge-pill" style={{ background: "var(--bg-el-subtle)", color: "var(--text-muted)" }}>
                          {row.tag}
                        </span>
                      </div>
                    ))}
                  </div>

                  {/* Custom properties */}
                  {otProps.map((prop, idx) => (
                    <div
                      key={`${prop.key}-${idx}`}
                      style={{
                        display: "grid",
                        gridTemplateColumns: "1fr 112px 1fr auto auto",
                        gap: 7,
                        marginBottom: 7,
                        alignItems: "center",
                      }}
                    >
                      <input
                        className="form-input"
                        style={{ height: 30, fontSize: 12.5 }}
                        value={prop.label}
                        placeholder={t("settings.types.propNamePlaceholder")}
                        onChange={(e) => {
                          const label = e.target.value;
                          setOtProps((prev) => prev.map((p, i) => (i === idx ? { ...p, label } : p)));
                        }}
                      />
                      <select
                        className="form-input"
                        style={{ height: 30, fontSize: 12.5 }}
                        value={prop.propType}
                        onChange={(e) => {
                          const propType = e.target.value as PropertyDefinition["propType"];
                          setOtProps((prev) => prev.map((p, i) => (i === idx ? { ...p, propType } : p)));
                        }}
                      >
                        <option value="text">{t("settings.types.propType.text")}</option>
                        <option value="number">{t("settings.types.propType.number")}</option>
                        <option value="date">{t("settings.types.propType.date")}</option>
                        <option value="select">{t("settings.types.propType.select")}</option>
                        <option value="multi_select">{t("settings.types.propType.multi_select")}</option>
                        <option value="checkbox">{t("settings.types.propType.checkbox")}</option>
                        <option value="url">{t("settings.types.propType.url")}</option>
                        <option value="rating">{t("settings.types.propType.rating")}</option>
                      </select>
                      <input
                        className="form-input"
                        style={{ height: 30, fontSize: 12.5 }}
                        value={
                          prop.key in propOptionsDrafts
                            ? propOptionsDrafts[prop.key]
                            : prop.options.join(", ")
                        }
                        disabled={prop.propType !== "select" && prop.propType !== "multi_select"}
                        placeholder={
                          prop.propType === "select" || prop.propType === "multi_select"
                            ? t("settings.types.propOptionsPlaceholder")
                            : "—"
                        }
                        onChange={(e) => {
                          const raw = e.target.value;
                          setPropOptionsDrafts((prev) => ({ ...prev, [prop.key]: raw }));
                        }}
                        onBlur={(e) => {
                          const options = e.target.value
                            .split(",")
                            .map((s) => s.trim())
                            .filter(Boolean);
                          setOtProps((prev) => prev.map((p, i) => (i === idx ? { ...p, options } : p)));
                          setPropOptionsDrafts((prev) => {
                            if (!(prop.key in prev)) return prev;
                            const next = { ...prev };
                            delete next[prop.key];
                            return next;
                          });
                        }}
                      />
                      <label
                        title={t("settings.types.propShowInCardTooltip")}
                        style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11.5, color: "var(--text-muted)", cursor: "pointer" }}
                      >
                        <input
                          type="checkbox"
                          checked={prop.showInCard}
                          onChange={(e) => {
                            const showInCard = e.target.checked;
                            setOtProps((prev) => prev.map((p, i) => (i === idx ? { ...p, showInCard } : p)));
                          }}
                          style={{ accentColor: "var(--text-primary)" }}
                        />
                        {t("settings.types.propCardLabel")}
                      </label>
                      <button
                        type="button"
                        className="icon-btn"
                        onClick={() => setOtProps((prev) => prev.filter((_, i) => i !== idx))}
                        title={t("settings.types.propDeleteTooltip")}
                      >
                        <Trash2 size={13.5} />
                      </button>
                    </div>
                  ))}

                  <button
                    type="button"
                    className="btn btn-sm"
                    style={{ marginTop: 4 }}
                    onClick={() => {
                      const uniqueKey =
                        typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
                          ? `prop_${crypto.randomUUID().replace(/-/g, "").slice(0, 8)}`
                          : `prop_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
                      setOtProps((prev) => [
                        ...prev,
                        {
                          key: uniqueKey,
                          label: t("settings.types.newPropDefault"),
                          propType: "text",
                          options: [],
                          showInCard: true,
                        },
                      ]);
                    }}
                  >
                    <Plus size={13} /> {t("settings.types.addProperty")}
                  </button>
                </div>

                {/* Templates for the selected object type */}
                {editingType && (
                  <div className="settings-section">
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 4 }}>
                      <div>
                        <div style={{ fontWeight: 650, fontSize: 14 }}>
                          {t("settings.templates.heading")}
                        </div>
                        <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 2 }}>
                          {t("settings.templates.desc", { name: typeName(editingType) })}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={busy}
                        onClick={async () => {
                          setBusy(true);
                          try {
                            const created = await api.upsertTemplate({
                              spaceId: bootstrap.activeSpace.id,
                              typeId: editingType.id,
                              name: t("template.studio.newDefaultName", {
                                type: typeName(editingType),
                              }),
                              description: "",
                              icon: otIcon || editingType.icon,
                              defaultTitle: "",
                              subtitle: "",
                              coverColor: otColor || editingType.color,
                              wideMode: otUiCfg.defaultWideLayout,
                              properties: {},
                              blocks: [{ blockType: "paragraph", content: "", props: {} }],
                            });
                            onBootstrapRefresh();
                            if (onOpenTemplateEditor) {
                              onClose();
                              onOpenTemplateEditor(created.id);
                            }
                          } catch (err) {
                            onToast(extractErrorMessage(err, lang), "error");
                          } finally {
                            setBusy(false);
                          }
                        }}
                      >
                        <Plus size={13} /> {t("settings.templates.newBtn")}
                      </button>
                    </div>

                    {(() => {
                      const typeTemplates = (bootstrap.templates || []).filter(
                        (tpl) => tpl.typeId === editingType.id,
                      );
                      return (
                        <>
                          {typeTemplates.length === 0 ? (
                            <div
                              style={{
                                padding: "14px 16px",
                                borderRadius: "var(--radius-md)",
                                border: "1px dashed var(--border-el)",
                                background: "var(--bg-canvas-subtle)",
                                fontSize: 12.5,
                                color: "var(--text-muted)",
                                marginTop: 8,
                              }}
                            >
                              {t("settings.templates.empty", { name: typeName(editingType) })}
                            </div>
                          ) : (
                            <div className="settings-template-list">
                              {typeTemplates.map((tpl) => {
                                const isDef = editingType.defaultTemplateId === tpl.id;
                                const badgeCol = tpl.coverColor || editingType.color;
                                return (
                                  <div key={tpl.id} className="settings-template-row">
                                    <span
                                      className="type-icon-pill"
                                      style={{ ...getTypeBadgeStyle(badgeCol), width: 26, height: 26 }}
                                    >
                                      <StudioIcon
                                        name={tpl.icon || editingType.icon}
                                        size={13}
                                        color={badgeCol}
                                      />
                                    </span>
                                    <div style={{ flex: 1, minWidth: 0 }}>
                                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                        <span style={{ fontWeight: 600, fontSize: 13 }}>{tpl.name}</span>
                                        {isDef && (
                                          <span
                                            className="badge-pill"
                                            style={{
                                              background: "var(--warning-soft)",
                                              color: "var(--warning)",
                                            }}
                                          >
                                            ★ {t("template.studio.defaultBadge")}
                                          </span>
                                        )}
                                      </div>
                                      <div
                                        style={{
                                          fontSize: 11.5,
                                          color: "var(--text-muted)",
                                          overflow: "hidden",
                                          textOverflow: "ellipsis",
                                          whiteSpace: "nowrap",
                                        }}
                                      >
                                        {tpl.description ||
                                          t("object.history.blocksCount", { count: tpl.blockCount })}
                                      </div>
                                    </div>

                                    <button
                                      type="button"
                                      className={`icon-btn ${isDef ? "active" : ""}`}
                                      title={t("settings.templates.defaultStarTip")}
                                      onClick={async () => {
                                        try {
                                          const nextDef = isDef ? null : tpl.id;
                                          await api.setDefaultTemplate(
                                            bootstrap.activeSpace.id,
                                            editingType.id,
                                            nextDef,
                                          );
                                          onBootstrapRefresh();
                                          onToast(
                                            nextDef
                                              ? t("template.studio.toast.defaultSet", {
                                                  name: tpl.name,
                                                  type: typeName(editingType),
                                                })
                                              : t("template.studio.toast.defaultCleared", {
                                                  type: typeName(editingType),
                                                }),
                                            "success",
                                          );
                                        } catch (err) {
                                          onToast(extractErrorMessage(err, lang), "error");
                                        }
                                      }}
                                    >
                                      <Star
                                        size={14}
                                        fill={isDef ? "var(--warning)" : "none"}
                                        style={{ color: isDef ? "var(--warning)" : undefined }}
                                      />
                                    </button>

                                    {onOpenTemplateEditor && (
                                      <button
                                        type="button"
                                        className="btn btn-sm"
                                        onClick={() => {
                                          onClose();
                                          onOpenTemplateEditor(tpl.id);
                                        }}
                                      >
                                        <Sparkles size={12} /> {t("settings.templates.editStudio")}
                                      </button>
                                    )}

                                    <button
                                      type="button"
                                      className="icon-btn"
                                      title={t("template.studio.duplicateBtn")}
                                      onClick={async () => {
                                        try {
                                          const copy = await api.duplicateTemplate(tpl.id);
                                          onBootstrapRefresh();
                                          onToast(
                                            t("template.studio.toast.duplicated", { name: copy.name }),
                                            "success",
                                          );
                                        } catch (err) {
                                          onToast(extractErrorMessage(err, lang), "error");
                                        }
                                      }}
                                    >
                                      <Copy size={13} />
                                    </button>

                                    <button
                                      type="button"
                                      className="icon-btn"
                                      title={t("template.studio.deleteBtn")}
                                      onClick={async () => {
                                        if (
                                          !window.confirm(
                                            t("template.studio.deleteConfirm", { name: tpl.name }),
                                          )
                                        ) {
                                          return;
                                        }
                                        try {
                                          await api.deleteTemplate(tpl.id);
                                          onBootstrapRefresh();
                                          onToast(
                                            t("db.toast.deletedTemplate", { name: tpl.name }),
                                            "info",
                                          );
                                        } catch (err) {
                                          onToast(extractErrorMessage(err, lang), "error");
                                        }
                                      }}
                                    >
                                      <Trash2 size={13} />
                                    </button>
                                  </div>
                                );
                              })}
                            </div>
                          )}

                          {editingType.slug === "daily_note" && typeTemplates.length > 0 && (
                            <div
                              style={{
                                marginTop: 12,
                                padding: "12px 14px",
                                borderRadius: "var(--radius-md)",
                                border: "1px solid var(--border-base)",
                                background: "var(--bg-front)",
                              }}
                            >
                              <div style={{ fontWeight: 600, fontSize: 12.5, marginBottom: 8 }}>
                                {t("settings.templates.dailyHeading")}
                              </div>
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 10,
                                  marginBottom: 8,
                                }}
                              >
                                <div>
                                  <div style={{ fontSize: 12.5 }}>
                                    {t("settings.templates.dailyAutoApplyLabel")}
                                  </div>
                                  <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                                    {t("settings.templates.dailyAutoApplyHint")}
                                  </div>
                                </div>
                                <button
                                  type="button"
                                  className={`toggle-switch ${otUiCfg.autoApplyDailyTemplate ? "on" : ""}`}
                                  onClick={() => {
                                    const nextCfg: ObjectTypeUiConfig = {
                                      ...otUiCfg,
                                      autoApplyDailyTemplate: !otUiCfg.autoApplyDailyTemplate,
                                    };
                                    setOtUiCfg(nextCfg);
                                    saveObjectTypeUiConfig(editingType.id, nextCfg, editingType.slug);
                                    void api
                                      .updateObjectTypeUiConfig(
                                        editingType.id,
                                        nextCfg as unknown as Record<string, unknown>,
                                      )
                                      .then(() => {
                                        onTypeUiConfigChanged();
                                        onBootstrapRefresh();
                                      });
                                  }}
                                />
                              </div>

                              <div className="weekday-template-grid">
                                {(["0", "1", "2", "3", "4", "5", "6"] as const).map((wd) => {
                                  const selectedTid = otUiCfg.weekdayTemplateIds?.[wd] || "";
                                  return (
                                    <div key={wd} style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                                      <span style={{ fontSize: 11, fontWeight: 600, color: "var(--text-muted)" }}>
                                        {t(`settings.templates.weekday.${wd}` as const)}
                                      </span>
                                      <select
                                        className="form-input"
                                        style={{ height: 28, fontSize: 11.5, padding: "0 6px" }}
                                        value={selectedTid}
                                        onChange={(e) => {
                                          const val = e.target.value;
                                          const nextWk = { ...(otUiCfg.weekdayTemplateIds || {}) };
                                          if (val) {
                                            nextWk[wd] = val;
                                          } else {
                                            delete nextWk[wd];
                                          }
                                          const nextCfg: ObjectTypeUiConfig = {
                                            ...otUiCfg,
                                            weekdayTemplateIds: nextWk,
                                          };
                                          setOtUiCfg(nextCfg);
                                          saveObjectTypeUiConfig(editingType.id, nextCfg, editingType.slug);
                                          void api
                                            .updateObjectTypeUiConfig(
                                              editingType.id,
                                              nextCfg as unknown as Record<string, unknown>,
                                            )
                                            .then(() => {
                                              onTypeUiConfigChanged();
                                              onBootstrapRefresh();
                                            });
                                        }}
                                      >
                                        <option value="">{t("settings.templates.weekdayFallback")}</option>
                                        {typeTemplates.map((tpl) => (
                                          <option key={tpl.id} value={tpl.id}>
                                            {tpl.name}
                                          </option>
                                        ))}
                                      </select>
                                    </div>
                                  );
                                })}
                              </div>
                            </div>
                          )}
                        </>
                      );
                    })()}
                  </div>
                )}

                {/* Page, card, and linking options */}
                <div className="settings-section">
                  <div style={{ fontWeight: 650, fontSize: 14, marginBottom: 3 }}>{t("settings.types.configHeading")}</div>
                  <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginBottom: 12 }}>
                    {t("settings.types.configDesc")}
                  </div>

                  {/* Page Accordion */}
                  <div className="accordion-card">
                    <button
                      type="button"
                      className="accordion-trigger"
                      onClick={() => setPageAccordionOpen((v) => !v)}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <SlidersHorizontal size={14} style={{ color: "var(--text-muted)" }} />
                        <span>{t("settings.types.pageAccordion")}</span>
                      </span>
                      {pageAccordionOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                    </button>

                    {pageAccordionOpen && (
                      <div className="accordion-body">
                        {/* 4 Visual Page Layout Wireframe Cards */}
                        <div>
                          <div style={{ fontWeight: 600, fontSize: 13 }}>{t("settings.types.pageLayout")}</div>
                          <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 2 }}>
                            {t("settings.types.pageLayoutDesc")}
                          </div>
                          <div className="layout-wireframe-grid">
                            {(
                              [
                                { id: "standard", label: t("settings.types.layout.standard") },
                                { id: "index_card", label: t("settings.types.layout.index_card") },
                                { id: "profile", label: t("settings.types.layout.profile") },
                                { id: "encyclopedia", label: t("settings.types.layout.encyclopedia") },
                              ] as const
                            ).map((lay) => (
                              <button
                                key={lay.id}
                                type="button"
                                className={`layout-wireframe-card ${otLayout === lay.id ? "active" : ""}`}
                                onClick={() => setOtLayout(lay.id)}
                              >
                                <div className="wireframe-mini">
                                  {lay.id === "standard" && (
                                    <>
                                      <div className="wf-bar title" />
                                      <div className="wf-bar" style={{ width: "85%" }} />
                                      <div className="wf-bar" style={{ width: "70%" }} />
                                    </>
                                  )}
                                  {lay.id === "index_card" && (
                                    <div style={{ margin: "auto", width: "76%", padding: 5, borderRadius: 4, border: "1px solid var(--border-el)", background: "var(--bg-front)", display: "flex", flexDirection: "column", gap: 3 }}>
                                      <div className="wf-bar title" style={{ width: "70%" }} />
                                      <div className="wf-bar" style={{ width: "90%" }} />
                                    </div>
                                  )}
                                  {lay.id === "profile" && (
                                    <div style={{ display: "flex", gap: 6, height: "100%", alignItems: "center" }}>
                                      <div style={{ width: 18, height: 18, borderRadius: "50%", background: "var(--border-el)", flexShrink: 0 }} />
                                      <div style={{ flex: 1, display: "flex", flexDirection: "column", gap: 4 }}>
                                        <div className="wf-bar title" style={{ width: "80%" }} />
                                        <div className="wf-bar" style={{ width: "65%" }} />
                                      </div>
                                    </div>
                                  )}
                                  {lay.id === "encyclopedia" && (
                                    <>
                                      <div style={{ display: "flex", gap: 4 }}>
                                        <div style={{ width: 14, height: 12, borderRadius: 2, background: "var(--border-el)" }} />
                                        <div className="wf-bar title" style={{ width: "65%", marginTop: 3 }} />
                                      </div>
                                      <div className="wf-bar" style={{ width: "95%" }} />
                                      <div className="wf-bar" style={{ width: "80%" }} />
                                    </>
                                  )}
                                </div>
                                <span style={{ fontSize: 12, fontWeight: 550 }}>{lay.label}</span>
                              </button>
                            ))}
                          </div>
                        </div>

                        {/* Wide layout */}
                        <div>
                          <div style={{ fontWeight: 600, fontSize: 13 }}>{t("settings.types.wideLayout")}</div>
                          <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 2, marginBottom: 8 }}>
                            {t("settings.types.wideLayoutDesc")}
                          </div>
                          <div className="segmented">
                            <button
                              type="button"
                              className={`seg-btn ${!otUiCfg.defaultWideLayout ? "active" : ""}`}
                              onClick={() => setOtUiCfg((c) => ({ ...c, defaultWideLayout: false }))}
                            >
                              {t("settings.types.normalLayout")}
                            </button>
                            <button
                              type="button"
                              className={`seg-btn ${otUiCfg.defaultWideLayout ? "active" : ""}`}
                              onClick={() => setOtUiCfg((c) => ({ ...c, defaultWideLayout: true }))}
                            >
                              {t("settings.types.useWideLayout")}
                            </button>
                          </div>
                        </div>

                        {/* Cover image mode & display */}
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 14 }}>
                          <div>
                            <div style={{ fontWeight: 600, fontSize: 13 }}>{t("settings.types.coverMode")}</div>
                            <div className="segmented" style={{ marginTop: 8 }}>
                              <button
                                type="button"
                                className={`seg-btn ${otUiCfg.coverMode === "small" ? "active" : ""}`}
                                onClick={() => setOtUiCfg((c) => ({ ...c, coverMode: "small" }))}
                              >
                                {t("settings.types.smallCover")}
                              </button>
                              <button
                                type="button"
                                className={`seg-btn ${otUiCfg.coverMode === "wide" ? "active" : ""}`}
                                onClick={() => setOtUiCfg((c) => ({ ...c, coverMode: "wide" }))}
                              >
                                {t("settings.types.wideCover")}
                              </button>
                            </div>
                          </div>
                          <div>
                            <div style={{ fontWeight: 600, fontSize: 13 }}>{t("settings.types.coverDisplay")}</div>
                            <div className="segmented" style={{ marginTop: 8 }}>
                              <button
                                type="button"
                                className={`seg-btn ${otUiCfg.coverFit === "contain" ? "active" : ""}`}
                                onClick={() => setOtUiCfg((c) => ({ ...c, coverFit: "contain" }))}
                              >
                                {t("settings.types.displayFullImage")}
                              </button>
                              <button
                                type="button"
                                className={`seg-btn ${otUiCfg.coverFit === "cover" ? "active" : ""}`}
                                onClick={() => setOtUiCfg((c) => ({ ...c, coverFit: "cover" }))}
                              >
                                {t("settings.types.cropToFill")}
                              </button>
                            </div>
                          </div>
                        </div>
                      </div>
                    )}
                  </div>

                  {/* Card View & Linking Accordion */}
                  <div className="accordion-card">
                    <button
                      type="button"
                      className="accordion-trigger"
                      onClick={() => setCardAccordionOpen((v) => !v)}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <Layers size={14} style={{ color: "var(--text-muted)" }} />
                        <span>{t("settings.types.cardAccordion")}</span>
                      </span>
                      {cardAccordionOpen ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                    </button>

                    {cardAccordionOpen && (
                      <div className="accordion-body">
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 14 }}>
                          <div>
                            <div style={{ fontWeight: 600, fontSize: 13, marginBottom: 8 }}>{t("settings.types.defaultView")}</div>
                            <div className="segmented">
                              {(["gallery", "wall", "kanban", "list", "table"] as DataViewMode[]).map((vm) => (
                                <button
                                  key={vm}
                                  type="button"
                                  className={`seg-btn ${otUiCfg.defaultView === vm ? "active" : ""}`}
                                  onClick={() => setOtUiCfg((c) => ({ ...c, defaultView: vm }))}
                                >
                                  {t(`db.view.${vm}` as const)}
                                </button>
                              ))}
                            </div>
                          </div>
                          <div>
                            <div style={{ fontWeight: 600, fontSize: 13, marginBottom: 8 }}>{t("settings.types.cardSize")}</div>
                            <div className="segmented">
                              {(["sm", "md", "lg"] as const).map((sz) => (
                                <button
                                  key={sz}
                                  type="button"
                                  className={`seg-btn ${otUiCfg.cardSize === sz ? "active" : ""}`}
                                  onClick={() => setOtUiCfg((c) => ({ ...c, cardSize: sz }))}
                                >
                                  {sz === "sm"
                                    ? t("settings.types.sizeSm")
                                    : sz === "md"
                                      ? t("settings.types.sizeMd")
                                      : t("settings.types.sizeLg")}
                                </button>
                              ))}
                            </div>
                          </div>
                        </div>

                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                          {(
                            [
                              ["cardShowCover", t("settings.types.cardShowCover")],
                              ["cardShowTags", t("settings.types.cardShowTags")],
                              ["cardShowProperties", t("settings.types.cardShowProperties")],
                              ["cardShowExcerpt", t("settings.types.cardShowExcerpt")],
                            ] as const
                          ).map(([key, lbl]) => (
                            <label
                              key={key}
                              style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 10px", borderRadius: 7, background: "var(--bg-base)", border: "1px solid var(--border-subtle)", fontSize: 12.5, cursor: "pointer" }}
                            >
                              <span>{lbl}</span>
                              <button
                                type="button"
                                className={`toggle-switch ${otUiCfg[key] ? "on" : ""}`}
                                onClick={() => setOtUiCfg((c) => ({ ...c, [key]: !c[key] }))}
                              />
                            </label>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                </div>

                {/* Save Button */}
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, paddingTop: 6 }}>
                  <button type="button" className="btn" onClick={() => setSelectedTypeId(null)}>
                    {t("settings.types.backToList")}
                  </button>
                  <button type="submit" className="btn btn-primary" disabled={busy}>
                    <Check size={14} /> {editingType ? t("settings.types.saveChanges") : t("settings.types.createType")}
                  </button>
                </div>

                {/* Danger Zone (Custom types only) */}
                {editingType && !editingType.isBuiltin && (
                  <div className="settings-section" style={{ marginTop: 22 }}>
                    <div style={{ fontWeight: 650, fontSize: 14, color: "var(--danger)", marginBottom: 4 }}>
                      {t("settings.types.deleteTitle")}
                    </div>
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginBottom: 12 }}>
                      {t("settings.types.deleteDescBefore")}
                      <strong>{t("settings.types.deleteDescStrong")}</strong>
                      {t("settings.types.deleteDescAfter")}
                    </div>
                    {!confirmDeleteType ? (
                      <button
                        type="button"
                        className="btn btn-danger btn-sm"
                        onClick={() => setConfirmDeleteType(true)}
                      >
                        <Trash2 size={13} /> {t("settings.types.deleteTitle")}
                      </button>
                    ) : (
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <button
                          type="button"
                          className="btn btn-danger btn-sm"
                          disabled={busy}
                          onClick={handleDeleteObjectType}
                        >
                          {t("settings.types.confirmDelete")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => setConfirmDeleteType(false)}
                        >
                          {t("common.cancel")}
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </form>
            )}

            {/* ==================== TAGS & COLLECTIONS ==================== */}
            {section === "tags_collections" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#9333EA")}>
                    <TagIcon size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.tags.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.tags.desc")}
                    </p>
                  </div>
                </div>

                <div className="settings-section">
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, marginBottom: 10 }}>
                    <div style={{ fontWeight: 650, fontSize: 14 }}>
                      {t("settings.tags.tagsCount", { count: bootstrap.tags.length })}
                    </div>
                    {onOpenTagsView && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          onClose();
                          onOpenTagsView();
                        }}
                      >
                        <TagIcon size={12.5} />
                        <span>{t("tags.action.openSettingsHub")}</span>
                      </button>
                    )}
                  </div>
                  <div style={{ display: "flex", gap: 7, marginBottom: 12 }}>
                    <input
                      className="form-input"
                      style={{ flex: 1, height: 30, fontSize: 13 }}
                      value={quickTagName}
                      onChange={(e) => setQuickTagName(e.target.value)}
                      placeholder={t("settings.tags.newTagPlaceholder")}
                    />
                    <select
                      className="form-input"
                      style={{ width: 110, height: 30, fontSize: 12.5 }}
                      value={quickTagColor}
                      onChange={(e) => setQuickTagColor(e.target.value)}
                    >
                      {COLOR_PALETTE.map((c) => (
                        <option key={c.key} value={c.hex}>{colorLabel(c.key, c.label)}</option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      onClick={async () => {
                        const clean = quickTagName.trim().replace(/^#/, "");
                        if (!clean) return;
                        try {
                          await api.createTag({
                            spaceId: bootstrap.activeSpace.id,
                            name: clean,
                            color: quickTagColor,
                            description: "",
                          });
                          setQuickTagName("");
                          onBootstrapRefresh();
                          onToast(t("settings.tags.tagCreated", { name: clean }), "success");
                        } catch (err) {
                          onToast(extractErrorMessage(err), "error");
                        }
                      }}
                    >
                      <Plus size={13} /> {t("common.add")}
                    </button>
                  </div>

                  <div style={{ display: "flex", flexWrap: "wrap", gap: 7 }}>
                    {bootstrap.tags.map((tg) => (
                      <div
                        key={tg.id}
                        className="tag-chip"
                        style={{ height: 26, padding: "0 8px", ...getTagBadgeStyle(tg.color) }}
                      >
                        <span>{tg.name}</span>
                        <span style={{ opacity: 0.7, fontSize: 10.5 }}>({tg.objectCount})</span>
                        <X
                          size={12}
                          style={{ marginLeft: 2, cursor: "pointer" }}
                          onClick={async () => {
                            try {
                              await api.deleteTag(tg.id);
                              onBootstrapRefresh();
                              onToast(t("settings.tags.tagDeleted", { name: tg.name }), "info");
                            } catch (err) {
                              onToast(extractErrorMessage(err), "error");
                            }
                          }}
                        />
                      </div>
                    ))}
                  </div>
                </div>

                <div className="settings-section">
                  <div style={{ fontWeight: 650, fontSize: 14, marginBottom: 10 }}>
                    {t("settings.tags.collectionsCount", { count: bootstrap.collections.length })}
                  </div>
                  <div style={{ display: "flex", gap: 7, marginBottom: 12 }}>
                    <input
                      className="form-input"
                      style={{ flex: 1, height: 30, fontSize: 13 }}
                      value={quickColName}
                      onChange={(e) => setQuickColName(e.target.value)}
                      placeholder={t("settings.tags.newColPlaceholder")}
                    />
                    <select
                      className="form-input"
                      style={{ width: 110, height: 30, fontSize: 12.5 }}
                      value={quickColColor}
                      onChange={(e) => setQuickColColor(e.target.value)}
                    >
                      {COLOR_PALETTE.map((c) => (
                        <option key={c.key} value={c.hex}>{colorLabel(c.key, c.label)}</option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      onClick={async () => {
                        const clean = quickColName.trim();
                        if (!clean) return;
                        try {
                          await api.createCollection({
                            spaceId: bootstrap.activeSpace.id,
                            name: clean,
                            description: "",
                            icon: "layers",
                            color: quickColColor,
                          });
                          setQuickColName("");
                          onBootstrapRefresh();
                          onToast(t("settings.tags.colCreated", { name: clean }), "success");
                        } catch (err) {
                          onToast(extractErrorMessage(err), "error");
                        }
                      }}
                    >
                      <Plus size={13} /> {t("common.add")}
                    </button>
                  </div>

                  <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                    {bootstrap.collections.map((c) => (
                      <div
                        key={c.id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          padding: "7px 10px",
                          borderRadius: 8,
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-front)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <StudioIcon name={c.icon} size={14} color={c.color} />
                          <span style={{ fontWeight: 550, fontSize: 13 }}>{c.name}</span>
                          <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>({c.objectCount})</span>
                        </div>
                        <button
                          type="button"
                          className="icon-btn"
                          onClick={async () => {
                            try {
                              await api.deleteCollection(c.id);
                              onBootstrapRefresh();
                              onToast(t("settings.tags.colDeleted", { name: c.name }), "info");
                            } catch (err) {
                              onToast(extractErrorMessage(err), "error");
                            }
                          }}
                          title={t("common.delete")}
                        >
                          <Trash2 size={13} />
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}

            {/* ==================== SECURITY & LOCK ==================== */}
            {section === "security" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#10B981")}>
                    <ShieldCheck size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.security.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.security.desc")}
                    </p>
                  </div>
                </div>

                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "1fr 1fr",
                    gap: 10,
                    background: "var(--bg-front)",
                    padding: 14,
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-base)",
                    marginBottom: 18,
                  }}
                >
                  {[
                    [
                      t("settings.security.fullDbTitle", {
                        cipher: securityStatus.dbEncryptionCipher,
                      }),
                      t("settings.security.fullDbDescEncrypted"),
                    ],
                    [
                      securityStatus.protectionMode === "two_factor"
                        ? t("settings.security.mode2fa")
                        : securityStatus.protectionMode === "passphrase"
                          ? t("settings.security.modePassphrase")
                          : t("settings.security.modeDpapi"),
                      t("settings.security.memHardening"),
                    ],
                    [
                      `SQLite ${securityStatus.walMode.toUpperCase()} + ${securityStatus.synchronousMode}`,
                      t("settings.security.walDesc"),
                    ],
                    [
                      t("settings.security.platformTitle"),
                      t("settings.security.platformDesc"),
                    ],
                  ].map(([titleText, descText]) => (
                    <div key={titleText} style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
                      <CheckCircle2 size={14} style={{ color: "var(--success)", marginTop: 2, flexShrink: 0 }} />
                      <div>
                        <div style={{ fontWeight: 600, fontSize: 12.5 }}>{titleText}</div>
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>{descText}</div>
                      </div>
                    </div>
                  ))}
                </div>

                <div
                  style={{
                    background: "var(--bg-front)",
                    border: "1px solid var(--border-base)",
                    borderRadius: "var(--radius-md)",
                    padding: 16,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                    <div>
                      <div style={{ fontWeight: 650, fontSize: 14 }}>{t("settings.security.masterTitle")}</div>
                      <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>
                        {t("settings.security.masterDesc", { count: securityStatus.confidentialObjectCount })}
                      </div>
                    </div>
                    <span
                      className="badge-pill"
                      style={{
                        background: securityStatus.passphraseEnabled ? "var(--success-soft)" : "var(--accent-soft)",
                        color: securityStatus.passphraseEnabled ? "var(--success)" : "var(--accent)",
                      }}
                    >
                      {securityStatus.protectionMode === "two_factor"
                        ? "2FA (DPAPI × Argon2id)"
                        : securityStatus.passphraseEnabled
                          ? "PASSPHRASE"
                          : "DPAPI AUTO"}
                    </span>
                  </div>

                  {!securityStatus.passphraseEnabled ? (
                    <form onSubmit={handleEnablePassphrase} style={{ marginTop: 12 }}>
                      <div className="form-field" style={{ marginBottom: 12 }}>
                        <label>{t("settings.security.chooseMode")}</label>
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8, marginTop: 4 }}>
                          <button
                            type="button"
                            onClick={() => setProtectionMode("two_factor")}
                            style={{
                              textAlign: "left",
                              padding: "9px 11px",
                              borderRadius: 8,
                              border:
                                protectionMode === "two_factor"
                                  ? "1.5px solid var(--accent)"
                                  : "1px solid var(--border-base)",
                              background:
                                protectionMode === "two_factor" ? "var(--accent-soft)" : "var(--bg-base)",
                              cursor: "pointer",
                            }}
                          >
                            <div style={{ fontWeight: 650, fontSize: 12.5 }}>
                              {t("settings.security.twoFactorTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                              {t("settings.security.twoFactorDesc")}
                            </div>
                          </button>
                          <button
                            type="button"
                            onClick={() => setProtectionMode("passphrase")}
                            style={{
                              textAlign: "left",
                              padding: "9px 11px",
                              borderRadius: 8,
                              border:
                                protectionMode === "passphrase"
                                  ? "1.5px solid var(--accent)"
                                  : "1px solid var(--border-base)",
                              background:
                                protectionMode === "passphrase" ? "var(--accent-soft)" : "var(--bg-base)",
                              cursor: "pointer",
                            }}
                          >
                            <div style={{ fontWeight: 650, fontSize: 12.5 }}>
                              {t("settings.security.passphraseOnlyTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                              {t("settings.security.passphraseOnlyDesc")}
                            </div>
                          </button>
                        </div>
                      </div>
                      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 10 }}>
                        <div className="form-field">
                          <label>{t("settings.security.newPassphrase")}</label>
                          <input
                            type="password"
                            className="form-input"
                            value={newPass}
                            onChange={(e) => setNewPass(e.target.value)}
                            required
                          />
                        </div>
                        <div className="form-field">
                          <label>{t("settings.security.confirmPassphrase")}</label>
                          <input
                            type="password"
                            className="form-input"
                            value={confirmPass}
                            onChange={(e) => setConfirmPass(e.target.value)}
                            required
                          />
                        </div>
                      </div>
                      <div className="form-field" style={{ maxWidth: 260 }}>
                        <label>{t("settings.security.autoLockLabel")}</label>
                        <input
                          type="number"
                          min={0}
                          max={240}
                          className="form-input"
                          value={autoLockMins}
                          onChange={(e) => setAutoLockMins(Number(e.target.value))}
                        />
                      </div>
                      <button type="submit" className="btn btn-primary" disabled={busy}>
                        <Lock size={14} />{" "}
                        {protectionMode === "two_factor"
                          ? t("settings.security.enable2faBtn")
                          : t("settings.security.enablePassBtn")}
                      </button>
                    </form>
                  ) : (
                    <div style={{ display: "flex", flexDirection: "column", gap: 12, marginTop: 12 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                        <label style={{ fontSize: 12.5 }}>{t("settings.security.autoLockInline")}</label>
                        <input
                          type="number"
                          min={0}
                          max={240}
                          className="form-input"
                          style={{ width: 84 }}
                          value={autoLockMins}
                          onChange={(e) => setAutoLockMins(Number(e.target.value))}
                        />
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={async () => {
                            try {
                              const s = await api.updateAutoLockMinutes(autoLockMins);
                              onSecurityUpdated(s);
                              onToast(t("settings.security.autoLockUpdated"), "success");
                            } catch (err) {
                              onToast(extractErrorMessage(err), "error");
                            }
                          }}
                        >
                          {t("common.update")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={async () => {
                            try {
                              await flushAllPendingSaves(2500);
                              const s = await api.lockVault();
                              onSecurityUpdated(s);
                              onClose();
                            } catch (err) {
                              onToast(extractErrorMessage(err), "error");
                            }
                          }}
                        >
                          <Lock size={13} /> {t("settings.security.lockNow")}
                        </button>
                      </div>

                      <form
                        onSubmit={handleChangePassphrase}
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 12,
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <div style={{ fontWeight: 600, fontSize: 12.5 }}>
                          {t("settings.security.changeTitle")}
                        </div>
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 8 }}>
                          <input
                            type="password"
                            className="form-input"
                            value={changeCurPass}
                            onChange={(e) => setChangeCurPass(e.target.value)}
                            placeholder={t("settings.security.currentPassPlaceholder")}
                            required
                          />
                          <input
                            type="password"
                            className="form-input"
                            value={changeNewPass}
                            onChange={(e) => setChangeNewPass(e.target.value)}
                            placeholder={t("settings.security.newPassPlaceholder")}
                            required
                          />
                          <input
                            type="password"
                            className="form-input"
                            value={changeConfirmPass}
                            onChange={(e) => setChangeConfirmPass(e.target.value)}
                            placeholder={t("settings.security.confirmNewPassPlaceholder")}
                            required
                          />
                        </div>
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                          <div className="segmented">
                            <button
                              type="button"
                              className={`seg-btn ${changeMode === "two_factor" ? "active" : ""}`}
                              style={{ fontSize: 11.5 }}
                              onClick={() => setChangeMode("two_factor")}
                            >
                              2FA (DPAPI × Argon2id)
                            </button>
                            <button
                              type="button"
                              className={`seg-btn ${changeMode === "passphrase" ? "active" : ""}`}
                              style={{ fontSize: 11.5 }}
                              onClick={() => setChangeMode("passphrase")}
                            >
                              Argon2id
                            </button>
                          </div>
                          <button type="submit" className="btn btn-sm btn-primary" disabled={busy}>
                            {t("settings.security.changeBtn")}
                          </button>
                        </div>
                      </form>

                      <form
                        onSubmit={handleDisablePassphrase}
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 12,
                          display: "flex",
                          alignItems: "center",
                          gap: 8,
                        }}
                      >
                        <input
                          type="password"
                          className="form-input"
                          style={{ flex: 1 }}
                          value={disablePass}
                          onChange={(e) => setDisablePass(e.target.value)}
                          placeholder={t("settings.security.disablePlaceholder")}
                        />
                        <button type="submit" className="btn btn-danger btn-sm" disabled={busy}>
                          {t("settings.security.disableBtn")}
                        </button>
                      </form>
                    </div>
                  )}
                </div>

                {/* Offline 160-bit Recovery Key Card */}
                <div
                  style={{
                    background: "var(--bg-front)",
                    border: "1px solid var(--border-base)",
                    borderRadius: "var(--radius-md)",
                    padding: 16,
                    marginTop: 14,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 12 }}>
                    <div>
                      <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 650, fontSize: 14 }}>
                        <KeyRound size={15} style={{ color: "var(--accent)" }} />
                        {t("settings.security.recoveryTitle")}
                      </div>
                      <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 4 }}>
                        {t("settings.security.recoveryDesc")}
                      </div>
                    </div>
                    <span
                      className="badge-pill"
                      style={{
                        background: securityStatus.hasRecoveryKey ? "var(--success-soft)" : "var(--bg-el)",
                        color: securityStatus.hasRecoveryKey ? "var(--success)" : "var(--text-muted)",
                        flexShrink: 0,
                      }}
                    >
                      {securityStatus.hasRecoveryKey
                        ? t("settings.security.recoveryActive")
                        : t("settings.security.recoveryUnset")}
                    </span>
                  </div>

                  {generatedRecoveryKey && (
                    <div
                      style={{
                        marginTop: 12,
                        padding: 12,
                        borderRadius: 8,
                        border: "1px solid var(--accent)",
                        background: "var(--accent-soft)",
                      }}
                    >
                      <div style={{ fontSize: 12, color: "var(--text-primary)", marginBottom: 8 }}>
                        {t("settings.security.recoveryOneTimeWarn")}
                      </div>
                      <div
                        style={{
                          fontFamily: "var(--font-mono)",
                          fontSize: 13.5,
                          fontWeight: 700,
                          letterSpacing: "0.06em",
                          padding: "10px 12px",
                          borderRadius: 6,
                          background: "var(--bg-base)",
                          border: "1px solid var(--border-base)",
                          userSelect: "all",
                          textAlign: "center",
                          marginBottom: 10,
                        }}
                      >
                        {generatedRecoveryKey}
                      </div>
                      <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={() => {
                            navigator.clipboard?.writeText(generatedRecoveryKey).catch(() => {});
                            setCopiedRecoveryKey(true);
                            onToast(t("settings.security.recoveryCopied"), "success");
                          }}
                        >
                          {copiedRecoveryKey ? <Check size={13} /> : <Copy size={13} />}{" "}
                          {t("settings.security.recoveryCopyBtn")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => setGeneratedRecoveryKey(null)}
                        >
                          {t("settings.security.recoveryDismiss")}
                        </button>
                      </div>
                    </div>
                  )}

                  <div style={{ marginTop: 12 }}>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busy}
                      onClick={handleGenerateRecoveryKey}
                    >
                      <KeyRound size={13} />{" "}
                      {securityStatus.hasRecoveryKey
                        ? t("settings.security.recoveryRegenerateBtn")
                        : t("settings.security.recoveryGenerateBtn")}
                    </button>
                  </div>
                </div>
              </div>
            )}

            {/* ==================== BACKUPS & INTEGRITY ==================== */}
            {section === "backup" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#0EA5E9")}>
                    <DatabaseBackup size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.backup.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.backup.desc")}
                    </p>
                  </div>
                </div>

                {health && (
                  <div
                    style={{
                      background: "var(--bg-front)",
                      borderRadius: "var(--radius-md)",
                      padding: 14,
                      border: "1px solid var(--border-base)",
                      marginBottom: 16,
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 8, fontWeight: 650, fontSize: 13.5 }}>
                        <HardDrive size={14} style={{ color: "var(--text-muted)" }} />
                        <span>{t("settings.backup.healthTitle")}</span>
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={diagLoading}
                        onClick={() => void refreshDiagnostics(true)}
                      >
                        <RefreshCw size={12} className={diagLoading ? "spin" : ""} /> {t("settings.backup.reverify")}
                      </button>
                    </div>
                    <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 10, fontSize: 12.5 }}>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>PRAGMA integrity_check</div>
                        <div style={{ fontWeight: 700, color: health.integrityOk ? "var(--success)" : "var(--danger)" }}>
                          {health.integrityOk ? "✓ OK" : health.integrityDetails}
                        </div>
                      </div>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>DB / WAL / Media</div>
                        <div style={{ fontWeight: 600 }}>
                          {formatBytes(health.dbSizeBytes)} / {formatBytes(health.walSizeBytes)} / {formatBytes(health.mediaSizeBytes)}
                        </div>
                      </div>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>Objects / Blocks</div>
                        <div style={{ fontWeight: 600 }}>{health.totalObjects} / {health.totalBlocks}</div>
                      </div>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>Graph Links</div>
                        <div style={{ fontWeight: 600 }}>{health.totalLinks}</div>
                      </div>
                    </div>
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(3, 1fr)",
                        gap: 10,
                        fontSize: 12,
                        marginTop: 10,
                        paddingTop: 10,
                        borderTop: "1px solid var(--border-subtle)",
                      }}
                    >
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>
                          {t("settings.backup.activeBlobsLabel")}
                        </div>
                        <div style={{ fontWeight: 600 }}>
                          {formatBytes(health.activeBlobBytes ?? health.mediaSizeBytes)} ·{" "}
                          {t("settings.backup.fileAssetsCount", {
                            count: health.totalFileAssets ?? 0,
                          })}
                        </div>
                      </div>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>
                          {t("settings.backup.snapshotBlobsLabel")}
                        </div>
                        <div style={{ fontWeight: 600 }}>
                          {formatBytes(health.snapshotOnlyBlobBytes ?? 0)}
                        </div>
                      </div>
                      <div>
                        <div style={{ color: "var(--text-muted)", fontSize: 11 }}>
                          {t("settings.backup.thumbCacheLabel")}
                        </div>
                        <div style={{ fontWeight: 600 }}>
                          {formatBytes(health.thumbCacheBytes ?? 0)}
                        </div>
                      </div>
                    </div>
                    <div style={{ marginTop: 8, fontSize: 11, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                      Vault: {health.vaultDirectory}
                    </div>
                  </div>
                )}

                <div
                  style={{
                    background: "var(--bg-front)",
                    border: "1px solid var(--border-base)",
                    borderRadius: "var(--radius-md)",
                    padding: 14,
                    marginBottom: 16,
                  }}
                >
                  <div style={{ fontWeight: 650, fontSize: 13.5, marginBottom: 4 }}>
                    {t("settings.backup.archiveTitle")}
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginBottom: 10 }}>
                    {t("settings.backup.archiveDesc")}
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                    <input
                      type="password"
                      className="form-input"
                      style={{ width: 250, height: 30, fontSize: 12.5 }}
                      value={archivePass}
                      onChange={(e) => setArchivePass(e.target.value)}
                      placeholder={t("settings.backup.archivePlaceholder")}
                    />
                    <button type="button" className="btn btn-sm btn-primary" disabled={busy} onClick={handleExportEncrypted}>
                      <Download size={13} /> {t("settings.backup.exportGcap")}
                    </button>
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={handleImportEncrypted}>
                      <Upload size={13} /> {t("settings.backup.importGcap")}
                    </button>
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center", marginTop: 10, paddingTop: 10, borderTop: "1px solid var(--border-subtle)" }}>
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={handleExportMarkdown}>
                      <FileOutput size={13} /> {t("settings.backup.exportMarkdown")}
                    </button>
                    <label
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 5,
                        fontSize: 12,
                        color: "var(--text-secondary)",
                        cursor: "pointer",
                        marginRight: 6,
                      }}
                    >
                      <input
                        type="checkbox"
                        checked={includeAttachmentsOnMd}
                        onChange={(e) => setIncludeAttachmentsOnMd(e.target.checked)}
                      />
                      <span>{t("settings.backup.includeAttachmentsLabel")}</span>
                    </label>
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={() => handleImportMarkdownOrJson("file")}>
                      <Upload size={13} /> {t("settings.backup.importFile")}
                    </button>
                    <button type="button" className="btn btn-sm" disabled={busy} onClick={() => handleImportMarkdownOrJson("folder")}>
                      <Upload size={13} /> {t("settings.backup.importFolder")}
                    </button>
                  </div>
                </div>

                <div>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", marginBottom: 8 }}>
                    <span style={{ fontWeight: 650, fontSize: 13.5 }}>
                      {t("settings.backup.snapshotsHeading", { count: snapshots.length })}
                    </span>
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      {snapshots.length > 0 && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={busy}
                          onClick={handlePurgeOldSnapshotsAndGc}
                        >
                          <Trash2 size={12.5} /> {t("settings.backup.purgeGcBtn")}
                        </button>
                      )}
                      <button type="button" className="btn btn-sm btn-primary" disabled={busy} onClick={handleCreateSnapshot}>
                        <DatabaseBackup size={13} /> {t("settings.backup.createSnapshotNow")}
                      </button>
                    </div>
                  </div>

                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {snapshots.map((snap) => (
                      <div
                        key={snap.filename}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 10,
                          padding: "8px 12px",
                          borderRadius: 8,
                          border: "1px solid var(--border-base)",
                          background: "var(--bg-front)",
                          fontSize: 12.5,
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontWeight: 600, fontFamily: "var(--font-mono)", fontSize: 12 }}>
                            {snap.filename}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {snap.kind} · {t("settings.backup.encryptedLabel")} · {formatBytes(snap.sizeBytes)} · SHA-256: {snap.sha256.slice(0, 16)}…
                          </div>
                        </div>
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <span
                            className="badge-pill"
                            style={{
                              background: snap.verified ? "var(--success-soft)" : "var(--danger-soft)",
                              color: snap.verified ? "var(--success)" : "var(--danger)",
                            }}
                          >
                            {snap.verified ? t("recovery.verified") : t("recovery.unverified")}
                          </span>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busy}
                            onClick={() => handleRestoreSnapshot(snap.filename)}
                          >
                            <RotateCcw size={12} /> {t("common.restore")}
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}

            {/* ==================== DATA MIGRATION ==================== */}
            {section === "migration" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#4F46E5")}>
                    <FolderInput size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>
                      {t("settings.capacities.paneTitle")}
                    </h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.capacities.desc")}
                    </p>
                  </div>
                </div>

                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "1fr 1fr",
                    gap: 10,
                    background: "var(--bg-front)",
                    padding: 14,
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-base)",
                    marginBottom: 18,
                  }}
                >
                  {[
                    [
                      t("settings.capacities.highlightZeroPlaintextTitle"),
                      t("settings.capacities.highlightZeroPlaintextDesc"),
                    ],
                    [
                      t("settings.capacities.highlightFidelityTitle"),
                      t("settings.capacities.highlightFidelityDesc"),
                    ],
                    [
                      t("settings.capacities.highlightLinksTitle"),
                      t("settings.capacities.highlightLinksDesc"),
                    ],
                    [
                      t("settings.capacities.highlightSpaceTitle"),
                      t("settings.capacities.highlightSpaceDesc"),
                    ],
                  ].map(([titleText, descText]) => (
                    <div key={titleText} style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
                      <CheckCircle2
                        size={14}
                        style={{ color: "var(--success)", marginTop: 2, flexShrink: 0 }}
                      />
                      <div>
                        <div style={{ fontWeight: 600, fontSize: 12.5 }}>{titleText}</div>
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                          {descText}
                        </div>
                      </div>
                    </div>
                  ))}
                </div>

                <div
                  style={{
                    background: "var(--bg-front)",
                    border: "1px solid var(--border-base)",
                    borderRadius: "var(--radius-md)",
                    padding: 16,
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 650, fontSize: 14, marginBottom: 4 }}>
                    <FolderInput size={15} style={{ color: "var(--accent)", flexShrink: 0 }} />
                    <span>{t("settings.capacities.title")}</span>
                  </div>
                  <div style={{ fontSize: 12, color: "var(--text-muted)", lineHeight: 1.55, marginBottom: 14 }}>
                    {t("settings.capacities.actionHint")}
                  </div>

                  <div
                    style={{
                      paddingTop: 12,
                      borderTop: "1px solid var(--border-subtle)",
                    }}
                  >
                    <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)", marginBottom: 8 }}>
                      {t("settings.capacities.destLabel")}
                    </div>
                    <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
                      <div className="segmented">
                        <button
                          type="button"
                          className={`seg-btn ${capDestMode === "new" ? "active" : ""}`}
                          style={{ fontSize: 12 }}
                          onClick={() => setCapDestMode("new")}
                        >
                          {t("settings.capacities.destNew")}
                        </button>
                        <button
                          type="button"
                          className={`seg-btn ${capDestMode === "current" ? "active" : ""}`}
                          style={{ fontSize: 12 }}
                          onClick={() => setCapDestMode("current")}
                        >
                          {t("settings.capacities.destCurrent", { name: bootstrap.activeSpace.name })}
                        </button>
                      </div>
                      {capDestMode === "new" && (
                        <input
                          type="text"
                          className="form-input"
                          style={{ width: 220, height: 30, fontSize: 12.5 }}
                          value={capNewSpaceName}
                          onChange={(e) => setCapNewSpaceName(e.target.value)}
                          placeholder={t("settings.capacities.newSpacePlaceholder")}
                        />
                      )}
                    </div>
                  </div>

                  <div
                    style={{
                      marginTop: 14,
                      paddingTop: 12,
                      borderTop: "1px solid var(--border-subtle)",
                    }}
                  >
                    <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)", marginBottom: 8 }}>
                      {t("settings.capacities.optionsLabel")}
                    </div>
                    <div style={{ display: "flex", flexDirection: "column", gap: 7, fontSize: 12.5, color: "var(--text-secondary)" }}>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 7, cursor: "pointer" }}>
                        <input
                          type="checkbox"
                          checked={capSkipBoilerplate}
                          onChange={(e) => setCapSkipBoilerplate(e.target.checked)}
                        />
                        <span>{t("settings.capacities.optSkipBoilerplate")}</span>
                      </label>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 7, cursor: "pointer" }}>
                        <input
                          type="checkbox"
                          checked={capMergeWeblinkThumbs}
                          onChange={(e) => setCapMergeWeblinkThumbs(e.target.checked)}
                        />
                        <span>{t("settings.capacities.optMergeWeblinkThumbs")}</span>
                      </label>
                      <label style={{ display: "inline-flex", alignItems: "flex-start", gap: 7, cursor: "pointer" }}>
                        <input
                          type="checkbox"
                          style={{ marginTop: 3 }}
                          checked={capFetchWeblinkMetadata}
                          onChange={(e) => setCapFetchWeblinkMetadata(e.target.checked)}
                        />
                        <span>
                          <span>{t("settings.capacities.optFetchWeblinkMetadata")}</span>
                          <span style={{ display: "block", fontSize: 11.5, color: "var(--text-muted)", marginTop: 1 }}>
                            {t("settings.capacities.optFetchWeblinkMetadataHint")}
                          </span>
                        </span>
                      </label>
                    </div>
                  </div>

                  <div
                    style={{
                      display: "flex",
                      flexWrap: "wrap",
                      gap: 8,
                      alignItems: "center",
                      marginTop: 16,
                      paddingTop: 14,
                      borderTop: "1px solid var(--border-subtle)",
                    }}
                  >
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={busy || capImporting}
                      onClick={() => void handleImportCapacities("zip")}
                    >
                      {capImportSource === "zip" ? <Loader2 size={13} className="spin" /> : <Upload size={13} />}
                      <span>
                        {capImportSource === "zip"
                          ? t("settings.capacities.importingBtn")
                          : t("settings.capacities.importZipBtn")}
                      </span>
                    </button>

                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busy || capImporting}
                      onClick={() => void handleImportCapacities("folder")}
                    >
                      {capImportSource === "folder" ? <Loader2 size={13} className="spin" /> : <FolderOpen size={13} />}
                      <span>
                        {capImportSource === "folder"
                          ? t("settings.capacities.importingBtn")
                          : t("settings.capacities.importFolderBtn")}
                      </span>
                    </button>
                  </div>
                </div>
              </div>
            )}

            {/* ==================== BROWSER CLIPPER (NATIVE MESSAGING) ==================== */}
            {section === "browser_clipper" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#EC4899")}>
                    <Globe size={20} />
                  </div>
                  <div>
                    <div className="settings-pane-title">{t("settings.clipper.title")}</div>
                    <div className="settings-pane-subtitle">{t("settings.clipper.subtitle")}</div>
                  </div>
                </div>

                {clipperLoading ? (
                  <div className="settings-card" style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <Loader2 size={15} className="spin" />
                    <span style={{ fontSize: 13, color: "var(--text-secondary)" }}>Loading...</span>
                  </div>
                ) : (
                  <>
                    <div className="settings-card">
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 12 }}>
                        <span style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.clipper.statusLabel")}</span>
                        <span
                          className="badge-pill"
                          style={
                            clipperStatus?.browsers.some((b) => b.registered)
                              ? { background: "var(--success-soft)", color: "var(--success)" }
                              : { background: "var(--bg-el-subtle)", color: "var(--text-muted)" }
                          }
                        >
                          {clipperStatus?.browsers.some((b) => b.registered)
                            ? t("settings.clipper.registered")
                            : t("settings.clipper.notRegistered")}
                        </span>
                      </div>

                      <div style={{ marginBottom: 14 }}>
                        <div style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)", marginBottom: 6 }}>
                          {t("settings.clipper.browsersLabel")}
                        </div>
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 10 }}>
                          {(clipperStatus?.browsers || [
                            { browser: "chrome", label: "Google Chrome", registered: false, registryValue: null },
                            { browser: "edge", label: "Microsoft Edge", registered: false, registryValue: null },
                            { browser: "brave", label: "Brave", registered: false, registryValue: null },
                          ]).map((b) => {
                            const checked = clipperBrowsers.includes(b.browser);
                            return (
                              <label
                                key={b.browser}
                                style={{
                                  display: "inline-flex",
                                  alignItems: "center",
                                  gap: 7,
                                  padding: "6px 10px",
                                  borderRadius: "var(--radius-sm)",
                                  border: "1px solid var(--border-base)",
                                  background: checked ? "var(--bg-el-subtle)" : "var(--bg-front)",
                                  fontSize: 12.5,
                                  cursor: "pointer",
                                }}
                              >
                                <input
                                  type="checkbox"
                                  checked={checked}
                                  onChange={(e) =>
                                    setClipperBrowsers((prev) =>
                                      e.target.checked
                                        ? [...prev, b.browser]
                                        : prev.filter((x) => x !== b.browser),
                                    )
                                  }
                                />
                                <span>{b.label}</span>
                                {b.registered && (
                                  <CheckCircle2 size={13} style={{ color: "var(--success)" }} />
                                )}
                              </label>
                            );
                          })}
                        </div>
                      </div>

                      <div className="form-field">
                        <label>{t("settings.clipper.extensionIdsLabel")}</label>
                        <textarea
                          rows={2}
                          className="form-input"
                          style={{ height: "auto", padding: "8px 10px", fontFamily: "var(--font-mono)", fontSize: 12 }}
                          value={clipperExtIdsText}
                          onChange={(e) => setClipperExtIdsText(e.target.value)}
                          placeholder={clipperStatus?.detectedExtensionId || "abcdefghijklmnopabcdefghijklmnop"}
                        />
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                          {clipperStatus?.detectedExtensionId
                            ? t("settings.clipper.extensionIdsHintDetected", {
                                detectedId: clipperStatus.detectedExtensionId,
                              })
                            : t("settings.clipper.extensionIdsHint")}
                        </div>
                      </div>

                      <div style={{ display: "flex", flexWrap: "wrap", gap: 8, marginTop: 12 }}>
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          disabled={clipperBusy || clipperBrowsers.length === 0}
                          onClick={async () => {
                            setClipperBusy(true);
                            try {
                              const ids = clipperExtIdsText
                                .split(/[\s,]+/)
                                .map((s) => s.trim())
                                .filter(Boolean);
                              const next = await api.registerBrowserExtension(ids, clipperBrowsers);
                              setClipperStatus(next);
                              setClipperExtIdsText(next.allowedExtensionIds.join("\n"));
                              onToast(t("settings.clipper.toast.registered"), "success");
                            } catch (err) {
                              onToast(extractErrorMessage(err), "error");
                            } finally {
                              setClipperBusy(false);
                            }
                          }}
                        >
                          {clipperBusy ? <Loader2 size={13} className="spin" /> : <Check size={13} />}
                          <span>{t("settings.clipper.registerBtn")}</span>
                        </button>

                        {clipperStatus?.manifestExists && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={clipperBusy}
                            onClick={async () => {
                              setClipperBusy(true);
                              try {
                                const next = await api.unregisterBrowserExtension();
                                setClipperStatus(next);
                                onToast(t("settings.clipper.toast.unregistered"), "info");
                              } catch (err) {
                                onToast(extractErrorMessage(err), "error");
                              } finally {
                                setClipperBusy(false);
                              }
                            }}
                          >
                            <Trash2 size={13} />
                            <span>{t("settings.clipper.unregisterBtn")}</span>
                          </button>
                        )}

                        {clipperStatus?.extensionDirHint && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            onClick={() => {
                              api.openBrowserExtensionFolder().catch((err) => onToast(extractErrorMessage(err), "error"));
                            }}
                          >
                            <FolderOpen size={13} />
                            <span>{t("settings.clipper.openExtFolderBtn")}</span>
                          </button>
                        )}
                      </div>

                      {clipperStatus && (
                        <div
                          style={{
                            marginTop: 14,
                            paddingTop: 12,
                            borderTop: "1px solid var(--border-subtle)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 5,
                            fontSize: 11.5,
                            color: "var(--text-muted)",
                          }}
                        >
                          <div>
                            <strong>{t("settings.clipper.manifestPathLabel")}:</strong>{" "}
                            <code className="selectable">{clipperStatus.manifestPath}</code>
                          </div>
                          <div>
                            <strong>{t("settings.clipper.pipeNameLabel")}:</strong>{" "}
                            <code className="selectable">{clipperStatus.pipeName}</code>
                          </div>
                        </div>
                      )}
                    </div>

                    <div className="settings-card" style={{ marginTop: 12 }}>
                      <div style={{ fontWeight: 600, fontSize: 13.5, marginBottom: 8 }}>
                        {t("settings.clipper.guideTitle")}
                      </div>
                      <div style={{ display: "flex", flexDirection: "column", gap: 6, fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.6 }}>
                        <div>{t("settings.clipper.guideStep1")}</div>
                        <div>{t("settings.clipper.guideStep2")}</div>
                        <div>{t("settings.clipper.guideStep3")}</div>
                      </div>
                    </div>
                  </>
                )}
              </div>
            )}

            {/* ==================== CLOUDFLARE R2 POST-QUANTUM E2EE SYNC ==================== */}
            {section === "sync" && (
              <SyncSettingsPanel
                autoSyncEnabled={autoSyncEnabled ?? true}
                onToggleAutoSync={(enabled) => onToggleAutoSync?.(enabled)}
                onOpenCloudflareSettings={() => setSection("cloudflare")}
                onWorkspaceMutated={onBootstrapRefresh}
                onVaultReplaced={onVaultRestored}
                onToast={onToast}
              />
            )}

            {/* ==================== CLOUDFLARE FREE TIER MONITOR ==================== */}
            {section === "cloudflare" && (
              <div>
                <div className="settings-pane-header">
                  <div className="settings-pane-icon" style={getTypeBadgeStyle("#F59E0B")}>
                    <Gauge size={20} />
                  </div>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700 }}>{t("settings.cf.title")}</h2>
                    <p style={{ margin: "3px 0 0", fontSize: 13, color: "var(--text-muted)" }}>
                      {t("settings.cf.desc")}
                    </p>
                  </div>
                </div>
                <CloudflareFreeTierMonitor
                  syncRevision={syncRevision}
                  onToast={onToast}
                />
              </div>
            )}
          </div>
        </div>
      </div>

      {deleteSpaceModalOpen && (
        <DeleteSpaceConfirmModal
          space={bootstrap.activeSpace}
          totalSpaces={bootstrap.spaces.length}
          onClose={() => setDeleteSpaceModalOpen(false)}
          onDeleted={(result, deletedName) => {
            setDeleteSpaceModalOpen(false);
            if (onSpaceDeleted) {
              onSpaceDeleted(result, deletedName);
            } else {
              onSwitchSpace?.(result.nextSpaceId);
              onClose();
            }
          }}
          onToast={onToast}
        />
      )}
    </div>
  );
};
