# GlassShare 3 – képernyőmegosztás és távvezérlés (Tauri + Rust)

Üveges (glassmorphism) felületű, alacsony késleltetésű képernyő- és hangmegosztó **távvezérléssel**, az AnyDesk / RustDesk mintájára.

## Gyors indítás (nem kell semmit telepíteni)

1. Dupla katt: **`GlassShare-szerver.exe`** (vagy `Szerver-inditas.bat`) – hagyd nyitva.
2. Dupla katt: **`GlassShare.exe`**. Egyetlen fájl, bárhová másolható (a szükséges WebView2Loader.dll be van építve).
3. A másik gépre elég a `GlassShare.exe`-t átmásolni, és a **Beállításokban** add meg a szerver címét
   Alapból a `wss://glassshare-signal.onrender.com` szerverhez kapcsolódik, így ehhez nem kell semmit beállítani.

> A Windows SmartScreen az első indításnál figyelmeztethet („A Windows megvédte a számítógépet”), mert a program nincs
> digitálisan aláírva: **További információ → Futtatás mindenképp**.
> A Windows 10/11-en a WebView2 alapból megvan.

## Hogyan működik?

```
 [Megosztó gép] ═══ kép + hang + vezérlés, közvetlenül (P2P, titkosítva) ═══ [Néző gép]
        │                                                                      │
        └──────────────► Jelzőszerver (csak bemutatkozás) ◄────────────────────┘
```

* **GlassShare.exe** (Tauri + Rust, ~13 MB, egyetlen fájl):
  * **natív motor** (alapértelmezett, `native/`): a képet közvetlenül a videókártyáról veszi (DXGI Desktop Duplication),
    GPU-n alakítja át, és a videókártya saját kódolója tömöríti (NVIDIA NVENC / AMD / Intel Quick Sync, Media Foundation),
    alacsony késleltetésű módban, B-képkockák nélkül. A rendszerhang WASAPI-val és Opus kódolóval megy, a küldés saját
    Rust WebRTC-vel (webrtc-rs). Nincs képernyőválasztó ablak, minden monitor azonnal váltható. Ha nincs hardveres kódoló,
    szoftveres (OpenH264) tartalékra vált; ha a natív motor egyáltalán nem indul, a böngészős motorra,
  * **böngészős motor** (tartalék, Beállítások → Rögzítő motor): a WebView2 (Chromium) beépített WebRTC-je, ablak is megosztható,
  * a **Rust** rész végzi a natív dolgokat: monitorok felismerése és a **távvezérlés** (egér, billentyűzet, görgő a Windows `SendInput`
    hívásával, fizikai scan kódokkal, így a magyar kiosztás is pontosan működik).
* **GlassShare-szerver.exe** (Rust, <1 MB): csak összeköti a gépeket (9 jegyű azonosító, kérés/elfogadás). A kép, a hang
  és a vezérlés **nem** megy át rajta.
* **STUN** (ingyenes Google/Cloudflare): a legtöbb otthoni routeren át közvetlen kapcsolatot épít.
* **TURN** (opcionális): ha két szigorú NAT/tűzfal miatt nincs közvetlen út (mobilnet, céges háló), ez továbbítja a forgalmat.

## Használat

**Megosztás (a te géped):**
* Bal kártya: a te 9 jegyű azonosítód. A „Megosztott forrás” gombbal előre kiválaszthatod a képernyőt; ha nem teszed, a
  kapcsolódás elfogadásakor kérdez rá. **A választóban pipáld be a „Rendszerhang megosztása” opciót**, ha hangot is akarsz.
* Minden kapcsolódást neked kell elfogadnod. A **„Távvezérlés engedélyezése”** kapcsolóval bármikor, élőben is letilthatod.
* **Több monitor:** az app mindegyik monitort elkéri egyszer (a választó egymás után feljön, a felirat mutatja, melyiket válaszd).
  Alapból **követés mód** megy: a néző mindig azt a monitort látja, amelyiken a te egered van. (Beállításokban kikapcsolható.)
* **Elsőbbség:** ha a gépnél ülve mozgatod az egeret vagy gépelsz, a néző vezérlése addig szünetel (és még ~0,7 mp-ig utána),
  így soha nem „harcoltok” az egérért. Amint abbahagyod, a néző azonnal újra vezérelhet.

**Nézés / vezérlés (a partner gépe):**
* Jobb kártya → partner azonosítója → *Kapcsolódás*.
* **Vezérlés** gomb az alsó sávon: be/ki. Ilyenkor az egér, a görgő és a billentyűzet (F5, Alt, nyilak stb. is) a távoli gépre megy.
  **Kilépés a vezérlésből: Ctrl+Alt+Q**. A Windows gomb a mellette lévő ikonnal küldhető.
  Ha a fő gépen épp dolgoznak, a sávon a „Fő gép használatban” jelzés látszik.
* **Monitorváltás:** az alsó sávon a célkereszt = követés mód, az 1, 2, 3… gombokkal pedig kézzel választhatsz monitort.
* Dupla katt / F11 = teljes képernyő. A statisztika gomb mutatja a becsült késleltetést, FPS-t, bitrátát, és hogy közvetlen vagy TURN-ös a kapcsolat.

**Fontos:** ha rendszergazdaként futó ablakot (pl. Feladatkezelő, telepítők) is vezérelni kell, a megosztó gépen a
`GlassShare.exe`-t **rendszergazdaként** kell indítani (a Windows különben nem engedi). A Ctrl+Alt+Del nem küldhető át.

## Interneten keresztül

A jelzőszervernek olyan helyen kell futnia, amit mindkét gép elér:

### A) Render.com – ingyenes, a legegyszerűbb
1. Töltsd fel ezt a mappát egy GitHub tárolóba (a `.gitignore` kihagyja a fordítási szemetet).
2. https://render.com → *New* → *Blueprint* → válaszd ki a tárolót (a `render.yaml` mindent beállít).
3. Kapsz egy címet, pl. `https://glassshare-signal.onrender.com`.
4. Mindkét gépen: **Beállítások → Jelzőszerver címe:** `wss://glassshare-signal.onrender.com` → *Mentés*.

> Az ingyenes Render 15 perc tétlenség után elalszik, ilyenkor az első kapcsolódás ~30 mp. Ez csak a bemutatkozást lassítja, a képet nem.

### B) Saját VPS (pl. Hetzner, ~4 €/hó) – a legjobb, mert TURN is futhat rajta
```
cd server && docker build -t glassshare . && docker run -d -p 8080:8080 --restart=always glassshare
```
`wss://`-hez tegyél elé Caddy-t vagy nginx-et.

### C) A saját gépeden, portátirányítással
Futtasd a `GlassShare-szerver.exe`-t, a routeren irányítsd a **8080/TCP** portot a gépedre (és engedd át a Windows tűzfalon);
a partner a `ws://<nyilvános-IP-d>:8080` címet adja meg.

### TURN beállítása
A szerver környezeti változókból adja tovább a TURN adatokat az appoknak:

| Változó | Példa |
|---|---|
| `TURN_URLS` | `turn:turn.pelda.hu:3478,turns:turn.pelda.hu:5349` |
| `TURN_USERNAME` / `TURN_CREDENTIAL` | fix felhasználónév/jelszó (pl. metered.ca, Cloudflare TURN) |
| `TURN_SECRET` | coturn `use-auth-secret` módhoz: ideiglenes jelszavakat generál |

## Minőség és késleltetés

* Nulla lejátszási puffer a nézőnél, 60 FPS (144-ig), natív felbontás, max. 20 Mbit/s (80-ig), H.264 hardveres kódolás (AV1/VP9/H.265 is választható).
* Hang: sztereó Opus 320 kbit/s (510-ig), zaj- és visszhangszűrés kikapcsolva.
* Vezérlés: az egérmozgás külön, nem ismétlő csatornán megy (egy elveszett csomag nem tartja fel a többit), a kattintás és a billentyű megbízható csatornán.
* Helyi hálózaton tipikusan 20–40 ms, interneten a ping + ~20–40 ms. Teljesen nulla késleltetés fizikailag nem létezik, de ez az AnyDesk-kel egy szinten van.

## Frissítések az appon belül

Az app indításkor (és 6 óránként) megnézi a GitHub tárolód legfrissebb **Release**-ét. Ha újabb verziót talál, felül megjelenik
egy „Új verzió érhető el” sáv: a **Frissítés** gomb letölti, kicseréli az .exe-t és újraindítja az appot.

* Alapból a `Blackone111/GlassShare` tárolót figyeli (Beállítások → Frissítések alatt átírható).
* Kiadások: https://github.com/Blackone111/GlassShare/releases
* Új verzió kiadása: GitHubon a tárolóban **Releases → Draft a new release** → *Tag*: pl. `v2.2.0` (mindig nagyobb szám, mint az
  előző) → húzd be a `GlassShare.exe`-t (és ha akarod a `GlassShare-szerver.exe`-t) → **Publish release**.
* A tag számának nagyobbnak kell lennie, mint az appban lévő verzió (a Beállítások alján látod), különben nem ajánlja fel.

## Hibakeresés

A natív motor naplója: `%LOCALAPPDATA%\GlassShare\glassshare.log` (melyik kódoló indult el, és ha valami nem sikerült, miért).

## Forráskód és saját fordítás

* `src/` – a felület (HTML/CSS/JS), `src-tauri/` – a Rust app (`src/input.rs` a távvezérlés), `server/` – a Rust jelzőszerver.
* `native/` – a natív motor: `src/win/capture.rs` (DXGI rögzítés), `src/win/mfenc.rs` (hardveres kódoló), `src/win/audio.rs`
  (WASAPI), `src/rtc.rs` (WebRTC küldő). A `vendor/webrtc-dtls` egy javított másolat (az új Chromium poszt-kvantum DTLS görbéje miatt).
* Saját fordításhoz: Rust (https://rustup.rs) + Visual Studio Build Tools (C++), majd `Telepito-keszitese.bat` → NSIS telepítő.
