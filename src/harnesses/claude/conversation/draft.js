function readDraft(p) {
    if (p.focus === true && typeof p.onSubmit === "function" &&
        typeof p.getInputMode === "function" && typeof p.getPastedContents === "function" &&
        typeof p.onChangeCursorOffset === "function" && typeof p.value === "string" &&
        Number.isInteger(p.cursorOffset)) {
        return {text: p.value, cursor_offset: p.cursorOffset};
    }
    return null;
}
