/* KunClient 官网脚本（Rust 版）：无框架，纯浏览器 API。
 * 与原站对应的行为：入场揭示（.rv）、导航阴影、移动菜单、FAQ 手风琴、
 * 顶部进度条、回到顶部按钮。JS 禁用时内容默认可见（.js 类不会加上）。 */
(function () {
  "use strict";

  var doc = document;

  /* 入场揭示：IntersectionObserver 给 .rv 加 .in（阈值 0.12，与原站一致） */
  var reveal = doc.querySelectorAll(".rv");
  if ("IntersectionObserver" in window && reveal.length) {
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("in");
          io.unobserve(entry.target);
        }
      });
    }, { threshold: 0.12 });
    reveal.forEach(function (el) { io.observe(el); });
  } else {
    reveal.forEach(function (el) { el.classList.add("in"); });
  }

  /* 导航：滚动超过 8px 加 .scrolled（底线 + 更实的底色） */
  var nav = doc.querySelector(".nav");
  /* 顶部进度条 */
  var progress = doc.querySelector(".progress");
  var ticking = false;
  function onScroll() {
    if (ticking) return;
    ticking = true;
    window.requestAnimationFrame(function () {
      ticking = false;
      var y = window.scrollY || doc.documentElement.scrollTop || 0;
      if (nav) nav.classList.toggle("scrolled", y > 8);
      if (progress) {
        var docH = doc.documentElement.scrollHeight - window.innerHeight;
        progress.style.width = (docH > 0 ? (y / docH) * 100 : 0) + "%";
      }
      var totop = doc.querySelector(".totop");
      if (totop) totop.classList.toggle("on", y > 400);
    });
  }
  window.addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  /* 移动菜单 */
  var toggle = doc.querySelector(".nav-toggle");
  var menu = doc.querySelector(".mobile-menu");
  if (toggle && menu) {
    toggle.addEventListener("click", function () {
      var open = menu.classList.toggle("open");
      toggle.setAttribute("aria-expanded", open ? "true" : "false");
    });
    menu.addEventListener("click", function (e) {
      if (e.target.tagName === "A") menu.classList.remove("open");
    });
  }

  /* FAQ 手风琴 */
  doc.querySelectorAll(".faq-q").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var item = btn.closest(".faq-item");
      if (!item) return;
      var open = item.classList.toggle("open");
      btn.setAttribute("aria-expanded", open ? "true" : "false");
    });
  });

  /* 回到顶部 */
  var totop = doc.querySelector(".totop");
  if (totop) {
    totop.addEventListener("click", function (e) {
      e.preventDefault();
      window.scrollTo({ top: 0, behavior: "smooth" });
    });
  }
})();
