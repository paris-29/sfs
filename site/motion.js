// Movement. Nothing depends on it: every function leaves the page as it would be
// without, also for people who asked their system for less of it.

const Motion = {
  get on() {
    return Boolean(window.gsap) && !matchMedia("(prefers-reduced-motion: reduce)").matches;
  },

  from(nodes, start, options) {
    const list = [...nodes].filter((n) => n?.isConnected);
    if (!this.on || !list.length) return;
    gsap.from(list, { ...start, duration: 0.45, ease: "power3.out", clearProps: "all", ...options });
  },

  /** Lockers swing shut one after another when the page opens. */
  wall(doors) {
    this.from(doors, { rotationY: -95, transformPerspective: 700, transformOrigin: "left center" }, {
      duration: 0.7,
      stagger: { each: 0.035, from: "start" },
    });
  },

  /** A door that has just got a file. */
  filled(door) {
    this.from([door], { rotationY: -110, transformPerspective: 700, transformOrigin: "left center" }, {
      duration: 0.9,
      ease: "back.out(1.4)",
    });
  },

  appear(node) {
    this.from([node], { y: 14, autoAlpha: 0 });
  },

  /** Something is going on, for as long as it takes. Returns how to stop it. */
  busy(node) {
    if (!this.on) return () => {};
    const tween = gsap.fromTo(node, { "--at": "0%" }, { "--at": "100%", duration: 1.4, ease: "none", repeat: -1 });
    return () => {
      tween.kill();
      node.style.removeProperty("--at");
    };
  },
};
