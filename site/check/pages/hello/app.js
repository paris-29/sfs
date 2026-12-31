const n = document.getElementById("n");
document.getElementById("tap").addEventListener("click", () => {
  n.textContent = Number(n.textContent) + 1;
});
