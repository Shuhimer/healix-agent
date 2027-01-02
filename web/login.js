// Run before the form is parsed. While the module and translations load,
// remember a submit intent on the form, never a separate copy of the code.
document.addEventListener("submit", event => {
  const form = event.target;
  if (form.id === "login" && !form.onsubmit) {
    event.preventDefault();
    form.dataset.queued = "true";
  }
});
document.addEventListener("input", event => {
  if (event.target.id === "code") delete event.target.form.dataset.queued;
});
