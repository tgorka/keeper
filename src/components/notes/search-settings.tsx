import { useEffect, useState } from "react";
import { FileControlled } from "@/components/settings/config-source-section";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { logFailure } from "@/lib/failure";
import {
  type EmbeddingModelVm,
  notesEmbeddingModelGet,
  notesServiceFileNamesGet,
  notesServiceFileNamesSet,
} from "@/lib/ipc/client";
import { useCapabilitiesStore, useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { useSettingLocked } from "@/lib/stores/config-layers";
import { useNotesSearchState } from "@/lib/stores/notes-search-state";

export const NOTES_SEARCH_SETTINGS_TITLE = "Notes search";
export const NOTES_MEANING_OFF_NOTICE =
  "Notes currently searches by words only and does not send notes or search queries to an embedding model.";
const NONE = "none";

export function SearchSettingsSection({ open }: { open: boolean }) {
  const [names, setNames] = useState("");
  const [savedNames, setSavedNames] = useState("");
  const [model, setModel] = useState<EmbeddingModelVm | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [saving, setSaving] = useState(false);
  const serviceFilesLocked = useSettingLocked("notes.service_file_names");
  const [error, setError] = useState<string | null>(null);
  const hydrated = useCapabilitiesStore((state) => state.hydrated);
  const phone = useIsReducedCapabilityPlatform();
  const showEmbedding = hydrated && !phone;
  const states = useNotesSearchState((state) => state.byVault);
  useEffect(() => {
    if (!open) return;
    let live = true;
    setLoaded(false);
    setError(null);
    void Promise.all([notesServiceFileNamesGet(), notesEmbeddingModelGet()])
      .then(([files, value]) => {
        if (!live) return;
        setNames(files.join(", "));
        setSavedNames(files.join(", "));
        setModel(value);
        setLoaded(true);
      })
      .catch((raw: unknown) => {
        logFailure("notes.searchSettingsRead")(raw);
        if (live) setError("Notes search settings could not be read.");
      });
    return () => {
      live = false;
    };
  }, [open]);

  const saveNames = async () => {
    if (!loaded || saving || names === savedNames) return;
    setSaving(true);
    setError(null);
    const files = names
      .split(",")
      .map((name) => name.trim())
      .filter(Boolean);
    try {
      await notesServiceFileNamesSet(files);
      const saved = await notesServiceFileNamesGet();
      setNames(saved.join(", "));
      setSavedNames(saved.join(", "));
    } catch (raw) {
      logFailure("notes.serviceFilesSave")(raw);
      setError("Service files could not be saved.");
    } finally {
      setSaving(false);
    }
  };
  const selected = model ? JSON.stringify([model.provider, model.model]) : NONE;
  const refusals = [
    ...new Set(
      Object.values(states)
        .filter((state) => state.phase === "refused")
        .map((state) => state.sentence)
        .filter(Boolean),
    ),
  ];
  return (
    <section
      id="notes-search-settings"
      className="mt-2 flex flex-col gap-2 border-border border-t pt-3 text-sm"
    >
      <p className="font-medium">{NOTES_SEARCH_SETTINGS_TITLE}</p>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="notes-service-files">Service files</Label>
        <FileControlled settingKey="notes.service_file_names" />
        <Input
          id="notes-service-files"
          value={names}
          disabled={!loaded || saving || serviceFilesLocked}
          onChange={(event) => setNames(event.target.value)}
          onBlur={() => void saveNames()}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              void saveNames();
            }
          }}
        />
        <p className="text-muted-foreground text-sm">
          Comma-separated file names, hidden from the note list in any folder, as are space
          definitions in the spaces folder. The eye toggle shows them again; links, Files and search
          everywhere still find them.
        </p>
      </div>
      {showEmbedding && (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="notes-embedding-model">Embedding model</Label>
          <Select value={selected} disabled>
            <SelectTrigger id="notes-embedding-model">
              <SelectValue placeholder="None — search by words only" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>None — search by words only</SelectItem>
              {model && (
                <SelectItem value={selected}>
                  {model.provider} · {model.model} (inactive)
                </SelectItem>
              )}
            </SelectContent>
          </Select>
          <p className="text-muted-foreground text-sm">{NOTES_MEANING_OFF_NOTICE}</p>
          {model && (
            <p role="status" className="text-muted-foreground text-sm">
              Saved model {model.provider} · {model.model} is kept in settings but not used.
            </p>
          )}
          {refusals.map((sentence) => (
            <p key={sentence} role="status" className="text-destructive text-sm">
              {sentence}
            </p>
          ))}
        </div>
      )}
      {error && (
        <p role="alert" className="text-destructive text-sm">
          {error}
        </p>
      )}
    </section>
  );
}
