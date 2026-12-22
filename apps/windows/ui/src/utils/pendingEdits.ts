/** A form keeps its last values until the corresponding write has succeeded. */
export class PendingEdits<T extends object> {
  private values: Partial<T> = {};
  private saving?: { values: Partial<T>; task: Promise<boolean> };

  get current(): Readonly<Partial<T>> {
    return this.values;
  }

  hasPending = (): boolean => Object.keys(this.values).length > 0;

  update(patch: Partial<T>): void {
    const keys = Object.keys(patch) as (keyof T)[];
    if (keys.every((key) => Object.is(this.values[key], patch[key]))) return;
    this.values = { ...this.values, ...patch };
  }

  /** Blur, a debounce timer and close can all request the same write. Share it until
   * it settles, while a new edit can still schedule a follow-up in the object's queue. */
  async save(write: () => Promise<boolean>): Promise<boolean> {
    if (!this.hasPending()) return true;
    if (this.saving?.values === this.values) return this.saving.task;
    const saving = { values: this.values, task: write() };
    this.saving = saving;
    try {
      return await saving.task;
    } finally {
      if (this.saving === saving) this.saving = undefined;
    }
  }

  discard(key: keyof T): void {
    const next = { ...this.values };
    delete next[key];
    this.values = next;
  }

  clear(): void {
    this.values = {};
  }

  /** Keep any field edited while the snapshot was being written, including empty strings. */
  acknowledge(snapshot: Readonly<Partial<T>>): void {
    const next = { ...this.values };
    for (const key of Object.keys(snapshot) as (keyof T)[]) {
      if (Object.is(next[key], snapshot[key])) delete next[key];
    }
    this.values = next;
  }
}
