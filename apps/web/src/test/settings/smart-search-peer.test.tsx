import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { SettingDefinition, SettingValue } from "../../api/settings";
import type { SmartSearchStatus } from "../../api/smartSearch";
import { SmartSearchSection } from "../../features/settings/SmartSearchSection";
import type { SettingsController } from "../../features/settings/useSettingsController";
import { fakeApi } from "../core/testkit";

// The dictionary picks the locale at import time and jsdom reports en-US: pin Spanish first.
vi.hoisted(() => Object.defineProperty(navigator, "language", { configurable: true, value: "es-ES" }));

const PEER_LABEL = "Indexar archivos de otros dispositivos";
const PEER_BODY =
  "Usa las vistas previas de tu bóveda (nunca descarga los archivos originales). Los archivos traídos desde Telegram no se indexan.";
const LOCKED_NOTICE = "Esta opción la controla la configuración de este equipo.";

type SchemaField = SettingDefinition & { hidden?: boolean };

const model = {
  dims: 768,
  display_name: "EmbeddingGemma 2",
  download_host: "huggingface.co",
  license_spdx: "Apache-2.0",
  license_url: "/api/smart-search/license",
  model_id: "embeddinggemma-2-q8_0",
  size_bytes: 309_855_456,
};

const statusOf = (overrides: Partial<SmartSearchStatus> = {}): SmartSearchStatus => ({
  can_use_now: false,
  download: { bytes_done: 0, bytes_total: 0 },
  error_code: null,
  failed_step: null,
  free_bytes: 52_613_349_376,
  indexing: { done: 0, total: 0 },
  locked: false,
  model,
  search_available: false,
  space_id: null,
  state: "off",
  suggest_in_onboarding: false,
  device_supported: true,
  update_available: null,
  waiting_network: false,
  ...overrides,
});

const ocrField: SettingDefinition = {
  apply_mode: "restart_worker",
  availability: "both",
  constraints: { choices: ["disabled", "mock", "rapidocr"], maximum: null, minimum: null },
  default: "disabled",
  editable: true,
  env_aliases: ["OCR_PROVIDER"],
  group: "ai",
  help_key: "settings.ocr_provider.help",
  key: "ocr_provider",
  label_key: "settings.ocr_provider.label",
  locked: false,
  probe: null,
  secret: false,
  source: "saved",
  type: "choice",
};

function makePeerField(overrides: Partial<SchemaField> = {}): SchemaField {
  return {
    apply_mode: "live",
    availability: "both",
    constraints: { choices: [], maximum: null, minimum: null },
    default: true,
    editable: true,
    env_aliases: ["BENTO_INDEX_PEER_ASSETS"],
    group: "ai",
    help_key: "settings.index_peer_assets.help",
    hidden: false,
    key: "index_peer_assets",
    label_key: "settings.index_peer_assets.label",
    locked: false,
    probe: null,
    secret: false,
    source: "saved",
    type: "boolean",
    ...overrides,
  };
}

type ControllerOptions = {
  draftValue?: boolean;
  peerField?: SchemaField | null;
  publicStorageBackend?: string;
  valuesStorageBackend?: string | null;
};

function makeController(options: ControllerOptions = {}): SettingsController {
  const peerField = options.peerField === undefined ? makePeerField() : options.peerField;
  const draftValue = options.draftValue ?? true;
  const publicStorageBackend = options.publicStorageBackend ?? "telegram";
  const valuesStorageBackend =
    options.valuesStorageBackend === undefined ? publicStorageBackend : options.valuesStorageBackend;

  const fields: SettingDefinition[] = peerField ? [ocrField, peerField] : [ocrField];
  const values: Record<string, SettingValue> = {
    embeddings_provider: { apply_mode: "restart_services", locked: false, source: "saved", value: "disabled" },
    index_peer_assets: { apply_mode: "live", locked: Boolean(peerField?.locked), source: "saved", value: draftValue },
    ocr_provider: { apply_mode: "restart_worker", locked: false, source: "saved", value: "disabled" },
  };
  if (valuesStorageBackend !== null) {
    values.storage_backend = {
      apply_mode: "restart_services",
      locked: false,
      source: "saved",
      value: valuesStorageBackend,
    };
  }

  return {
    applyOutcome: null,
    applyProgress: [],
    conflict: false,
    dataMigration: null,
    desktop: null,
    dirty: false,
    discard: vi.fn(),
    dismissImport: vi.fn(),
    draft: { embeddings_provider: "disabled", index_peer_assets: draftValue, ocr_provider: "disabled" },
    error: null,
    exportSafe: vi.fn(),
    fieldErrors: {},
    importPreview: null,
    importPreviewFromFile: vi.fn(),
    importValues: vi.fn(),
    isApplying: false,
    isLoading: false,
    isReclaiming: false,
    isValidating: false,
    pickPath: vi.fn(),
    probe: vi.fn(),
    publicSettings: { embeddings_state: "disabled", ocr_state: "disabled", storage_backend: publicStorageBackend },
    reclaim: vi.fn(),
    reclaimError: null,
    reclaimResult: null,
    refresh: vi.fn(),
    resetGroup: vi.fn(),
    save: vi.fn(),
    schema: { fields, revision: 3 },
    setDataMigration: vi.fn(),
    setValue: vi.fn(),
    validate: vi.fn(),
    validation: null,
    values: { revision: 3, values },
  };
}

async function renderSection(options: ControllerOptions = {}) {
  const api = fakeApi({
    "GET /addons": () => ({ items: [] }),
    "GET /smart-search": () => statusOf(),
  });
  const state = makeController(options);
  render(
    <SmartSearchSection client={api.client} controller={state} idlePollIntervalMs={null} pollIntervalMs={60_000} />,
  );
  const semantic = await screen.findByRole("checkbox", { name: "Buscar por significado" });
  await waitFor(() => expect(semantic).toBeEnabled());
  return { api, state };
}

/** Keyboard activation of a focused native control: it must be reachable, then Space/Enter dispatches a click. */
function pressWithKeyboard(element: HTMLElement) {
  element.focus();
  expect(element).toHaveFocus();
  fireEvent.click(element);
}

afterEach(() => {
  cleanup();
});

describe("Búsqueda inteligente › Indexar archivos de otros dispositivos", () => {
  it("renders the Spanish label, helper text, and toggles index_peer_assets via keyboard and click", async () => {
    const { state } = await renderSection({
      draftValue: true,
      peerField: makePeerField({ hidden: false }),
      publicStorageBackend: "telegram",
    });

    const control = screen.getByRole("checkbox", { name: PEER_LABEL });
    expect(control).toBeEnabled();
    expect(control).toBeChecked();

    const descriptionId = control.getAttribute("aria-describedby");
    expect(descriptionId).toBeTruthy();
    const description = document.getElementById(descriptionId!);
    expect(description).toHaveTextContent(PEER_BODY);
    expect(description).not.toHaveTextContent(LOCKED_NOTICE);

    pressWithKeyboard(control);
    expect(state.setValue).toHaveBeenCalledWith("index_peer_assets", false);

    cleanup();

    const second = await renderSection({
      draftValue: false,
      peerField: makePeerField({ hidden: false }),
      publicStorageBackend: "telegram",
    });
    const offControl = screen.getByRole("checkbox", { name: PEER_LABEL });
    expect(offControl).not.toBeChecked();

    pressWithKeyboard(offControl);
    expect(second.state.setValue).toHaveBeenCalledWith("index_peer_assets", true);
  });

  it("hides the toggle when storage_backend is local", async () => {
    await renderSection({
      peerField: makePeerField({ hidden: false }),
      publicStorageBackend: "local",
      valuesStorageBackend: "local",
    });
    expect(screen.queryByRole("checkbox", { name: PEER_LABEL })).not.toBeInTheDocument();
    expect(screen.queryByText(PEER_BODY)).not.toBeInTheDocument();

    cleanup();

    // Also hides when storage_backend is only reported via publicSettings.
    await renderSection({
      peerField: makePeerField({ hidden: false }),
      publicStorageBackend: "local",
      valuesStorageBackend: null,
    });
    expect(screen.queryByRole("checkbox", { name: PEER_LABEL })).not.toBeInTheDocument();
  });

  it("hides the toggle when peerField.hidden is true or absent from the schema", async () => {
    await renderSection({ peerField: makePeerField({ hidden: true }), publicStorageBackend: "telegram" });
    expect(screen.queryByRole("checkbox", { name: PEER_LABEL })).not.toBeInTheDocument();
    expect(screen.queryByText(PEER_BODY)).not.toBeInTheDocument();

    cleanup();

    await renderSection({ peerField: null, publicStorageBackend: "telegram" });
    expect(screen.queryByRole("checkbox", { name: PEER_LABEL })).not.toBeInTheDocument();
  });

  it("disables the toggle and shows the locked notice when peerField.locked is true", async () => {
    const { state } = await renderSection({
      draftValue: true,
      peerField: makePeerField({ hidden: false, locked: true }),
      publicStorageBackend: "telegram",
    });

    const control = screen.getByRole("checkbox", { name: PEER_LABEL });
    expect(control).toBeDisabled();
    expect(control).toBeChecked();

    const descriptionId = control.getAttribute("aria-describedby");
    expect(descriptionId).toBeTruthy();
    const description = document.getElementById(descriptionId!);
    expect(description).toHaveTextContent(PEER_BODY);
    expect(description).toHaveTextContent(LOCKED_NOTICE);

    fireEvent.click(control);
    expect(state.setValue).not.toHaveBeenCalled();
  });
});
