// Called by the app (main.rs) with what went wrong.
window.showProblem = ({ title, text, log }) => {
  document.getElementById('title').textContent = title
  document.getElementById('text').textContent = text
  const lines = document.getElementById('log')
  lines.textContent = log
  lines.hidden = !log
}
