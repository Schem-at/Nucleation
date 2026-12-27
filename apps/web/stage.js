/** The picture: any number of parts in one scene, seen by a camera that goes
    around a point. It draws only when something has changed. */
import * as THREE from 'three';

/** Vertical, in radians. */
export const FIELD_OF_VIEW = Math.PI / 6;
/** Radians a second when left to turn by itself. */
const TURNTABLE = 0.5;

/** The camera's own axes in the world: around from the south, then down from overhead. */
export const axes = (theta, phi) => ({
  right: [Math.cos(theta), 0, -Math.sin(theta)],
  up: [-Math.cos(phi) * Math.sin(theta), Math.sin(phi), -Math.cos(phi) * Math.cos(theta)],
  back: [Math.sin(phi) * Math.sin(theta), Math.cos(phi), Math.sin(phi) * Math.cos(theta)],
});

export class Stage {
  /** Where the camera is, and where it is going if it is on its way. */
  at = { theta: 0, phi: 1, radius: 10, target: [0, 0, 0] };
  goal = null;
  spinning = false;
  /** Called after each picture. */
  onframe = null;

  #renderer; #canvas; #frame = 0; #last = 0;
  #scene = new THREE.Scene();
  #camera = new THREE.PerspectiveCamera(FIELD_OF_VIEW * 180 / Math.PI, 1, 0.1, 1000);
  #parts = []; #textures = []; #materials = new Map(); #bounds = new THREE.Box3();

  constructor(canvas) {
    this.#canvas = canvas;
    this.#renderer = new THREE.WebGLRenderer({ canvas, antialias: true, powerPreference: 'high-performance' });
    this.#renderer.setClearColor(0x0a0d12);
    const sun = new THREE.DirectionalLight(0xffffff, 1.3);
    sun.position.set(-0.4, 0.9, 1);
    this.#scene.add(new THREE.HemisphereLight(0xffffff, 0x8f959e, 2.6), sun);
    this.#scene.matrixWorldAutoUpdate = true;
    this.#camera.matrixAutoUpdate = false;
    canvas.addEventListener('webglcontextrestored', () => this.draw());
    new ResizeObserver(() => this.draw(true)).observe(canvas);
  }

  get aspect() { return this.#canvas.clientWidth / Math.max(1, this.#canvas.clientHeight); }
  /** What the last picture took to draw. */
  get load() { const { calls, triangles } = this.#renderer.info.render; return { calls, triangles, parts: this.#parts.length }; }

  // ---- what is in it -------------------------------------------------------

  clear() {
    for (const { group } of this.#parts) {
      this.#scene.remove(group);
      for (const mesh of group.children) mesh.geometry.dispose();
    }
    for (const material of this.#materials.values()) material.dispose();
    for (const texture of this.#textures) { texture.dispose(); texture.image.close(); }
    this.#parts = []; this.#textures = []; this.#materials.clear();
    this.#bounds.makeEmpty();
    this.draw();
  }

  async addImages(images) {
    for (const { type, bytes } of images) {
      const picture = await createImageBitmap(new Blob([bytes], { type }), { premultiplyAlpha: 'none', colorSpaceConversion: 'none' });
      const texture = new THREE.Texture(picture);
      texture.flipY = false;
      texture.colorSpace = THREE.SRGBColorSpace;
      // An atlas: blurring or shrinking it would mix neighbouring textures.
      texture.magFilter = texture.minFilter = THREE.NearestFilter;
      texture.generateMipmaps = false;
      texture.needsUpdate = true;
      this.#textures.push(texture);
    }
  }

  /** Add a part and return the box around it, as [low corner, high corner]. */
  add({ pieces }) {
    const group = new THREE.Group();
    for (const { position, normal, uv, color, index, scale, move, material } of pieces) {
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute('position', new THREE.BufferAttribute(position, 4));
      geometry.setAttribute('normal', new THREE.BufferAttribute(normal, 4, true));
      geometry.setAttribute('uv', new THREE.BufferAttribute(uv, 2));
      geometry.setAttribute('color', new THREE.BufferAttribute(color, 4, !(color instanceof Float32Array)));
      geometry.setIndex(new THREE.BufferAttribute(index, 1));
      const mesh = new THREE.Mesh(geometry, this.#material(material));
      mesh.scale.set(...scale);
      mesh.position.set(...move);
      group.add(mesh);
    }
    this.#scene.add(group);
    group.updateMatrixWorld(true);
    const box = new THREE.Box3().setFromObject(group);
    // Nothing in here moves again.
    group.traverse((node) => { node.matrixAutoUpdate = node.matrixWorldAutoUpdate = false; });
    this.#parts.push({ group });
    this.#bounds.union(box);
    this.draw();
    return [box.min.toArray(), box.max.toArray()];
  }

  /** Show one part by itself, or all of them for -1. */
  only(index) {
    this.#parts.forEach(({ group }, i) => { group.visible = index < 0 || i === index; });
    this.draw();
  }

  #material({ alphaMode, alphaCutoff, doubleSided, image }) {
    const key = [alphaMode, alphaCutoff, doubleSided, image].join();
    if (!this.#materials.has(key)) this.#materials.set(key, new THREE.MeshLambertMaterial({
      map: this.#textures[image] ?? null, vertexColors: true,
      side: doubleSided ? THREE.DoubleSide : THREE.FrontSide,
      alphaTest: alphaMode === 'MASK' ? alphaCutoff : 0,
      transparent: alphaMode === 'BLEND', depthWrite: alphaMode !== 'BLEND',
    }));
    return this.#materials.get(key);
  }

  // ---- where it is seen from -----------------------------------------------

  /** Ease towards a place, or go there at once. */
  send(goal, jump = false) {
    if (jump) { this.at = goal; this.goal = null; } else this.goal = goal;
    this.draw();
  }
  spin(on) { this.spinning = on; this.draw(); }

  /** Ask for a picture. A new size gets its own at once, since resizing empties the canvas. */
  draw(now = false) {
    if (now) { cancelAnimationFrame(this.#frame); this.#frame = 0; this.#paint(performance.now()); }
    else this.#frame ||= requestAnimationFrame((time) => { this.#frame = 0; this.#paint(time); });
  }

  #paint(time) {
    // The first picture after a rest has no time behind it.
    const seconds = Math.min(0.1, Math.max(0, (time - this.#last) / 1000)) || 1 / 60, resting = !this.goal && !this.spinning;
    if (this.goal) this.#ease(seconds);
    else if (this.spinning) this.at = { ...this.at, theta: this.at.theta + TURNTABLE * seconds };
    this.#last = resting ? Infinity : time;

    const { clientWidth, clientHeight } = this.#canvas, { theta, phi, radius, target } = this.at, { right, up, back } = axes(theta, phi);
    if (!clientWidth || !clientHeight) return;
    const ratio = Math.min(2, devicePixelRatio || 1), size = this.#renderer.getSize(new THREE.Vector2());
    if (size.x !== clientWidth || size.y !== clientHeight || this.#renderer.getPixelRatio() !== ratio) {
      this.#renderer.setPixelRatio(ratio);
      this.#renderer.setSize(clientWidth, clientHeight, false);
    }
    const eye = target.map((v, a) => v + back[a] * radius);
    this.#camera.matrix.set(right[0], up[0], back[0], eye[0], right[1], up[1], back[1], eye[1], right[2], up[2], back[2], eye[2], 0, 0, 0, 1);
    this.#camera.matrixWorldNeedsUpdate = true;
    // Just enough depth for the scene, so that faces a hair apart do not flicker.
    const ball = this.#bounds.getBoundingSphere(new THREE.Sphere()), away = ball.center.distanceTo(new THREE.Vector3(...eye));
    this.#camera.near = Math.max(0.1, (away - ball.radius) * 0.95);
    this.#camera.far = Math.max(this.#camera.near + 10, (away + ball.radius) * 1.05);
    this.#camera.aspect = this.aspect;
    this.#camera.updateProjectionMatrix();
    this.#renderer.render(this.#scene, this.#camera);
    this.onframe?.();
    if (this.goal || this.spinning) this.draw();
  }

  #ease(seconds) {
    const blend = 1 - Math.exp(-14 * seconds), { at, goal } = this, mix = (from, to) => from + (to - from) * blend;
    const next = { theta: mix(at.theta, goal.theta), phi: mix(at.phi, goal.phi), radius: at.radius * (goal.radius / at.radius) ** blend, target: at.target.map((v, a) => mix(v, goal.target[a])) };
    const near = Math.abs(next.theta - goal.theta) < 0.001 && Math.abs(next.phi - goal.phi) < 0.001 && Math.abs(next.radius / goal.radius - 1) < 0.001
      && next.target.every((v, a) => Math.abs(v - goal.target[a]) < goal.radius * 0.0005);
    this.at = near ? goal : next;
    if (near) this.goal = null;
  }
}
