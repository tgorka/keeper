import { type FormEvent, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { logFailure } from "@/lib/failure";
import { ShelfFailure } from "@/lib/keeperbook/shelf";

export function RenamePanel({
  title,
  onRename,
  onDone,
}: {
  readonly title: string;
  onRename(title: string): Promise<void>;
  onDone(): void;
}) {
  const id = useId();
  const [name, setName] = useState(title);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next = name.trim();
    if (next === "") {
      setProblem("Enter a name.");
      return;
    }
    if (next === title) {
      onDone();
      return;
    }
    setBusy(true);
    try {
      await onRename(next);
      onDone();
    } catch (error) {
      setBusy(false);
      if (error instanceof ShelfFailure) {
        setProblem(error.reason === "name_taken" ? "This name is already in use." : error.message);
        return;
      }
      logFailure("keeperbook.rename")(error);
      setProblem("The page could not be renamed.");
    }
  };
  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-2 px-2 pb-2">
      <Input
        data-first-focus=""
        aria-label="Name"
        aria-invalid={problem !== null}
        aria-describedby={problem === null ? undefined : id}
        className="h-11"
        maxLength={80}
        value={name}
        onChange={(event) => {
          setName(event.target.value);
          setProblem(null);
        }}
      />
      {problem !== null && (
        <p id={id} role="alert" className="text-destructive text-sm">
          {problem}
        </p>
      )}
      <Button type="submit" variant="outline" className="h-11 self-start px-4" disabled={busy}>
        Done
      </Button>
    </form>
  );
}
