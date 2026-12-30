(() => {
  if (!navigator.clipboard?.writeText) return;
  document.documentElement.classList.add("js-copy");
  for (const button of document.querySelectorAll(".copy")) {
    button.addEventListener("click", async () => {
      const code = button.closest(".codebox")?.querySelector("pre code");
      if (!code) return;
      const status = button.closest(".codebox").querySelector("[role=status]");
      clearTimeout(button.copyTimer);
      try {
        await navigator.clipboard.writeText(code.textContent);
        button.textContent = "Copied";
        status.textContent = "Code copied to clipboard.";
      } catch {
        button.textContent = "Select code to copy";
        status.textContent = "Clipboard unavailable. Select the code to copy it." ;
      }
      button.copyTimer = setTimeout(() => { button.textContent = "Copy"; status.textContent = ""; }, 2400);
    });
  }
})();
