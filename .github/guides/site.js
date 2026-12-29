const choices = document.querySelectorAll("[data-example]");
for (const button of choices) {
  button.addEventListener("click", () => {
    for (const choice of choices) {
      choice.setAttribute("aria-pressed", String(choice === button));
      document.getElementById(choice.dataset.example).hidden = choice !== button;
    }
  });
}

for (const block of document.querySelectorAll(".sample pre, .article pre")) {
  const code = block.querySelector("code");
  if (!code || !navigator.clipboard) continue;
  const copy = document.createElement("button");
  copy.textContent = "Copy";
  copy.className = "copy";
  copy.setAttribute("aria-live", "polite");
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      copy.textContent = "Copied";
    } catch {
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      copy.textContent = "Selected";
    }
    setTimeout(() => { copy.textContent = "Copy"; }, 2000);
  });
  block.before(copy);
}
