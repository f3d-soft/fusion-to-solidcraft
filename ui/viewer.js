// The View part card's 3D view: a WebGL2 drawing of the display mesh view_part sends
// (src/view.rs). Drag turns the part, Shift-drag or right-drag moves it, the wheel zooms,
// double-click goes back to the starting view. Z is up, as in Fusion and SolidCraft.
"use strict";

const Viewer = (() => {
  const VS = `#version 300 es
  in vec3 p; in vec3 n; in vec3 c;
  uniform mat4 mv, pr;
  out vec3 vn; out vec3 vc;
  void main() { vn = mat3(mv) * n; vc = c; gl_Position = pr * mv * vec4(p, 1.0); }`;
  const FS = `#version 300 es
  precision mediump float;
  in vec3 vn; in vec3 vc;
  out vec4 o;
  void main() {
    vec3 N = normalize(vn);
    if (!gl_FrontFacing) N = -N;
    float key = max(dot(N, normalize(vec3(0.35, 0.55, 0.75))), 0.0);
    float fill = max(dot(N, normalize(vec3(-0.6, -0.2, 0.5))), 0.0);
    vec3 h = normalize(normalize(vec3(0.35, 0.55, 0.75)) + vec3(0.0, 0.0, 1.0));
    float spec = pow(max(dot(N, h), 0.0), 40.0);
    o = vec4(vc * (0.28 + 0.62 * key + 0.22 * fill) + vec3(0.18 * spec), 1.0);
  }`;

  const b64 = (s) => {
    const bin = atob(s);
    const u = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
    return u.buffer;
  };

  // column-major 4x4 helpers
  const ident = () => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  function mul(a, b) {
    const r = new Array(16).fill(0);
    for (let c = 0; c < 4; c++) for (let rr = 0; rr < 4; rr++) for (let k = 0; k < 4; k++) r[c * 4 + rr] += a[k * 4 + rr] * b[c * 4 + k];
    return r;
  }
  const rotX = (t) => [1, 0, 0, 0, 0, Math.cos(t), Math.sin(t), 0, 0, -Math.sin(t), Math.cos(t), 0, 0, 0, 0, 1];
  const rotZ = (t) => [Math.cos(t), Math.sin(t), 0, 0, -Math.sin(t), Math.cos(t), 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  const trans = (x, y, z) => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1];
  function persp(fovy, aspect, near, far) {
    const f = 1 / Math.tan(fovy / 2);
    return [f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) / (near - far), -1, 0, 0, (2 * far * near) / (near - far), 0];
  }

  function create(canvas) {
    const gl = canvas.getContext("webgl2", { antialias: true });
    if (!gl) return null;
    const sh = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
      return s;
    };
    const prog = gl.createProgram();
    gl.attachShader(prog, sh(gl.VERTEX_SHADER, VS));
    gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, FS));
    gl.linkProgram(prog);
    const loc = { p: gl.getAttribLocation(prog, "p"), n: gl.getAttribLocation(prog, "n"), c: gl.getAttribLocation(prog, "c"), mv: gl.getUniformLocation(prog, "mv"), pr: gl.getUniformLocation(prog, "pr") };
    const vao = gl.createVertexArray();
    const bufs = [gl.createBuffer(), gl.createBuffer(), gl.createBuffer(), gl.createBuffer()];

    let count = 0;
    let centre = [0, 0, 0];
    let radius = 1;
    let view; // {yaw, pitch, dist, panX, panY}
    const home = () => ({ yaw: -Math.PI / 4, pitch: -Math.PI / 3.2, dist: 1, panX: 0, panY: 0 });
    view = home();

    function setMesh(m) {
      gl.bindVertexArray(vao);
      const attr = (i, data, l, type, norm) => {
        gl.bindBuffer(gl.ARRAY_BUFFER, bufs[i]);
        gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
        gl.enableVertexAttribArray(l);
        gl.vertexAttribPointer(l, 3, type, norm, 0, 0);
      };
      attr(0, b64(m.positions), loc.p, gl.FLOAT, false);
      attr(1, b64(m.normals), loc.n, gl.BYTE, true);
      attr(2, b64(m.colors), loc.c, gl.UNSIGNED_BYTE, true);
      const idx = b64(m.indices);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, bufs[3]);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, idx, gl.STATIC_DRAW);
      gl.bindVertexArray(null);
      count = idx.byteLength / 4;
      const b = m.bbox || [-1, -1, -1, 1, 1, 1];
      centre = [(b[0] + b[3]) / 2, (b[1] + b[4]) / 2, (b[2] + b[5]) / 2];
      radius = Math.max(1e-6, Math.hypot(b[3] - b[0], b[4] - b[1], b[5] - b[2]) / 2);
      view = home();
      draw();
    }

    function draw() {
      const dpr = window.devicePixelRatio || 1;
      const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
      const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
      if (canvas.width !== w || canvas.height !== h) {
        canvas.width = w;
        canvas.height = h;
      }
      gl.viewport(0, 0, w, h);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      if (!count) return;
      gl.enable(gl.DEPTH_TEST);
      gl.useProgram(prog);
      const fov = (30 * Math.PI) / 180;
      const d = (radius / Math.sin(fov / 2)) * 1.08 * view.dist;
      let mv = trans(-centre[0], -centre[1], -centre[2]);
      mv = mul(rotZ(view.yaw), mv);
      mv = mul(rotX(view.pitch), mv);
      mv = mul(trans(view.panX * radius, view.panY * radius, -d), mv);
      gl.uniformMatrix4fv(loc.mv, false, new Float32Array(mv));
      gl.uniformMatrix4fv(loc.pr, false, new Float32Array(persp(fov, w / h, Math.max(d - radius * 3, d / 1000), d + radius * 3)));
      gl.bindVertexArray(vao);
      gl.drawElements(gl.TRIANGLES, count, gl.UNSIGNED_INT, 0);
      gl.bindVertexArray(null);
    }

    let drag = null;
    canvas.addEventListener("contextmenu", (e) => e.preventDefault());
    canvas.addEventListener("pointerdown", (e) => {
      drag = { x: e.clientX, y: e.clientY, pan: e.shiftKey || e.button === 2 || e.button === 1 };
      canvas.setPointerCapture(e.pointerId);
    });
    canvas.addEventListener("pointermove", (e) => {
      if (!drag) return;
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      drag.x = e.clientX;
      drag.y = e.clientY;
      if (drag.pan) {
        const k = (2.2 * view.dist) / canvas.clientHeight;
        view.panX += dx * k;
        view.panY -= dy * k;
      } else {
        view.yaw += dx * 0.01;
        view.pitch = Math.min(0, Math.max(-Math.PI, view.pitch + dy * 0.01));
      }
      requestAnimationFrame(draw);
    });
    canvas.addEventListener("pointerup", () => (drag = null));
    canvas.addEventListener(
      "wheel",
      (e) => {
        e.preventDefault();
        view.dist = Math.min(20, Math.max(0.05, view.dist * Math.exp(e.deltaY * 0.0012)));
        requestAnimationFrame(draw);
      },
      { passive: false },
    );
    canvas.addEventListener("dblclick", () => {
      view = home();
      draw();
    });
    new ResizeObserver(() => requestAnimationFrame(draw)).observe(canvas);

    return {
      setMesh,
      clear() {
        count = 0;
        draw();
      },
      draw,
    };
  }

  return { create };
})();
