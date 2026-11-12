# KunClient C++/Qt6 閺嬪嫬缂撻幐鍥у础

> 2026-10-10 鐠?KunClient 娑撹浼愮粙瀣╃矤 .NET/WPF 鏉╀胶些閸?**C++20 / Qt6 / CMake + Ninja閿涘湣SYS2 MinGW64閿?*閵?
> 閺?.NET 闁炬拝绱檂KunFlashTool.slnx` / `dotnet publish` / `tools/obfuscate-build.js` / Obfuscar閿涘鍑℃禍?2026-11-07 **瑜拌绨崇粔濠氭珟**閿?
> C# 閺冄呭濠ф劗鐖滄稉搴ｆ祲閸忓啿浼愰崗鐤壖閺堫剙娼庡韫矤娴犳挸绨遍崚鐘绘珟閿涘本婀版禒鎾崇氨娑撳秴鍟€閸栧懎鎯堟禒璁崇秿 .NET 閺嬪嫬缂撻柧鎹愮熅閵?

## 瀹搞儱鍙块柧鎾呯礄閺堫剚婧€瀹告彃姘ㄧ紒顏庣礆

| 缂佸嫪娆?| 娴ｅ秶鐤?| 閻楀牊婀?|
|------|------|------|
| GCC | `<MSYS2>/mingw64/bin/g++.exe` | 16.2.0+ (MinGW64) |
| CMake | `<MSYS2>/mingw64/bin/cmake.exe` | 3.24+ |
| Ninja | `<MSYS2>/mingw64/bin/ninja.exe` | 1.11+ |
| Qt6 | `<MSYS2>/mingw64/`閿涘牏閮寸紒鐔洪獓鐎瑰顥婇敍?| 6.5+閿涘苯鎯?Core/Gui/Widgets/Network/SerialPort/Xml |

閳跨媴绗?閺堫剚婧€ **閺?MSVC cl.exe**閿涙矖windeployqt6` **韫囧懐鍔ф径杈Е**閿涘牆鍞撮柈?spawn `qtpaths` 鐞氼偅瀚ら敍澶嗏偓鏂衡偓?
娓氭繆绂嗛柈銊ц閻?build-release.sh 閻?ldd 闂傤厼瀵橀弬瑙勵攳閿涘奔绗夌憰浣烘暏 windeployqt6閵?

## 閻╊喖缍嶇紒鎾寸€?

```
src/cpp/
閳规壕鏀㈤埞鈧?CMakeLists.txt          # 妞よ泛鐪伴弸鍕紦閿涘潷roject KunClient閿?
閳规壕鏀㈤埞鈧?CMakePresets.json        # mingw64-release / mingw64-debug 妫板嫯顔?
閳规壕鏀㈤埞鈧?build-release.sh         # Release 閸忋劍绁︾粙瀣剁窗閺嬪嫬缂?DLL闂傤厼瀵?strip+md5閿涘牐顫嗘稉瀣剁礆
閳规壕鏀㈤埞鈧?build-release.cmd        # 閸氬奔绗傞敍瀹憁d 閸栧懓顥?
閳规壕鏀㈤埞鈧?tools/set-version.js     # 閻楀牊婀伴崣椋庣埠娑撯偓閽€鐣屽仯閺囧瓨鏌婇敍鍫ｎ潌閵嗗瞼澧楅張顒傤吀閻炲棎鈧稄绱?
閳规壕鏀㈤埞鈧?BUILD.md                 # 閺堫剚鏋冩禒?
閳规壕鏀㈤埞鈧?core/ transport/ protocol/ storage/ oplus/ app/   # EDL 瀵洘鎼搁敍鍧皐t::edl閿涘矂娴傞弨鐟板З閿?
閳规壕鏀㈤埞鈧?cli/                     # 閺冪姴銇?CLI 濡€崇础閿?-cli閿涘DJSON stdin/stdout閿?
閳规壕鏀㈤埞鈧?kc/                      # KunClient 閻楄婀佹禒锝囩垳閿涘潣c:: 閸涜棄鎮曠粚娲？閿?
閳?  閳规壕鏀㈤埞鈧?config/    AppStatePaths / ClientConfig / AppSettings
閳?  閳规壕鏀㈤埞鈧?net/       HttpClient / ServerGate / ChunkedDownloader
閳?  閳规壕鏀㈤埞鈧?auth/      AuthSession / LoginStorage / MembershipService / ForceLogout / Fdl*
閳?  閳规壕鏀㈤埞鈧?security/  DpapiBlob / EnvInspector / EnvReportService / StrObf.h
閳?  閳规壕鏀㈤埞鈧?update/    UpdateService
閳?  閳规壕鏀㈤埞鈧?tools/     PlatformToolsManager
閳?  閳规壕鏀㈤埞鈧?devices/   DeviceWatcher / UsbDeviceNotifier
閳?  閳规柡鏀㈤埞鈧?version.h  閻楀牊婀扮敮鎼佸櫤閿涘牐鎯ら悙閫涚娑撯偓閿?
閳规壕鏀㈤埞鈧?ui/                      # MainShell閿涘牅鏅堕弽蹇擃嚤閼割亜顦绘竟绛圭礆+ pages/ widgets/ theme/
閳规壕鏀㈤埞鈧?resources/               # QSS 濞ｈ鲸绁稉濠氼暯 + 閸ョ偓鐖ｉ敍?qrc閿?
閳规柡鏀㈤埞鈧?tests/                   # GptParserTest / EdlFlashPageUiTest 等（ctest）
```

## 閺冦儱鐖堕弸鍕紦

```bash
# Debug閿涘牆鎻╅柅鐔诲嚡娴狅綇绱眀uild/ 閻╊喖缍嶉敍?
export PATH="/e/msys64/mingw64/bin:$PATH"
cd /e/flashtool/src/cpp
cmake -G Ninja -DCMAKE_BUILD_TYPE=Debug -B build -S .
cmake --build build --parallel
./build/KunClient.exe --screenshot shot.png        # GUI 閸愭帞鍎?
./build/kc-edl-flash-ui-tests.exe && ./build/kc-core-tests.exe

# Release 閸忋劍绁︾粙瀣剁礄閺嬪嫬缂?+ dist/ 闁劎璁?+ strip + md5閿涘本甯归懡鎰絺閻楀牏鏁ら敍?
./build-release.sh              # 閸忋劑鍣?
./build-release.sh --no-strip   # 娣囨繄鏆€缁楋箑褰块幒鎺撶叀瀹曗晜绨?
./build-release.sh --clean      # 濞?build-release/ 闁插秴缂?
```

娴溠呭⒖閿涙瓪dist/KunClient.exe`閿涘瀫1.6MB閿涘trip 閸氬函绱? DLL 闂傤厼瀵?+ `platforms/`閵?
`dist/` 閸欘垳瀚粩瀣箥鐞涘矉绱欐稉宥勭贩鐠?PATH 闁插瞼娈?mingw64閿涘绱濋崣鎴犲鐏忚鲸妲搁幍鎾圭箹娑擃亞娲拌ぐ鏇樷偓?

## 閸楁洘鏋冩禒璺哄絺鐢啫瀵橀敍鍧刡uild-static.sh`閿?

閸欐垹澧楁禍銈勭帛閻ㄥ嫭妲?*閸楁洑閲?exe**閿涘奔绗夐弰?`dist/` 閻╊喖缍嶉妴鍌滄暏 `build-static.sh`閿?

```bash
bash src/cpp/build-static.sh --7z                 # 閼奉亜濮╅柅?Qt閿涙稐楠囬崙?strip 閸?exe + UPX + 7z
bash src/cpp/build-static.sh --min-qt --7z --suffix min   # 缁墽鐣?Qt + 鐢箑鎮楃紓鈧敍鍫滅瑝鐟曞棛娲婂鎻掑絺鐢啫绨抽張顒婄礆
bash src/cpp/build-static.sh --std-qt --no-upx    # 闁啰鏁撻梻顭掔窗闁偓閸ョ偟閮寸紒?qt6-static閵嗕椒绗夐崢瀣紦
```

### 娑撱倕顨?Qt閿涘奔缍嬬粔顖氭▕ 35%

| 濡€崇础 | Qt 閸撳秶绱?| strip 閸?exe | 鐠囧瓨妲?|
|---|---|---|---|
| `--std-qt` | `<MSYS2>/ucrt64/qt6-static` | ~42.4MB | 閺冄嗩攽娑?|
| `--min-qt` | `E:/qt6-min/6.12.0` | **~27.7MB** | 閼奉亜缂撶划鍓х暆 Qt閿涘苯鎮?Qt 6.12.0 |
| 閼奉亜濮╅敍鍫ョ帛鐠併倧绱?| 閹恒垺绁撮崚?min 閸撳秶绱戠亸杈╂暏 min | ~27.7MB | 閺嬪嫬缂撻弮銉ョ箶娴兼碍澧﹂崡?`[Qt] 缁墽鐣?Qt 閳ヮ泦 |

缁墽鐣?Qt 鐟佷焦甯€娴?OpenGL / Vulkan / OpenSSL / SQL / PrintSupport / PDF / Movie / QtConcurrent閵?
**鐎瑰鍙忛幀褍鍑￠弽?*閿涙俺绻栨禍娑樻躬 `src/cpp` 閸忋劑鍣?grep **0 婢跺嫬绱╅悽?*閿涙鲍IF/JPEG 鐟欙絿鐖滈崳銊ょ矝閸︻煉绱欓懛顏勭暰娑斿鍎楅弲顖欑瑝閸欐濂栭崫宥忕礆閿?
娑撳孩鐖ｉ崙鍡欏鏉╃偞濯跨€佃鐦仦蹇氭杸閺嶅洭顣介弽蹇旀闁界喎鎮楃敮褎瀵氱痪鐟扮暚閸忋劋绔撮懛杈剧幢`--netcheck` / `--env-check` 閸?rc=0閵?

### 娴ｆ挾袧閸掑棗鐪伴敍鍫濈杽濞村绱?

```
59.6MB  閺?strip閿涘牆鐢崗銊╁劥鐠嬪啳鐦粭锕€褰块敍?
42.4MB  strip 閸氬函绱欓弽鍥у櫙 Qt閿?
27.7MB  strip 閸氬函绱欑划鍓х暆 Qt閿?             閳?5%
13.1MB  閺嶅洤鍣?Qt + UPX --best --lzma      閳?9%
 8.5MB  缁墽鐣?Qt + UPX --best --lzma      閳?0%   閳?閸欏苯鍤崡宕囨暏閿涘奔鍞禒鐤潌娑?
 7.3MB  缁墽鐣?Qt + 7z -mx=9               閳?3%   閳?娴ｆ挾袧閺堚偓鐏忓骏绱濋棁鈧憴锝呭竾娑撯偓濞?
```

**UPX 閻ㄥ嫪鍞禒?*閿涙俺袙閸樺鈧妞傜痪?926ms閿涘牊鐦″▎鈥虫儙閸旑煉绱氶敍灞芥儙閸斻劍鈧粯妞傞梹澶歌厬娴?5.9s 閳?7.5s閿?
娑?UPX 婢瑰啿婀?360 / 閻忣偆绮х粵澶嬫絻鏉烆垯绗傞張?*鐠囶垱濮ゆ搴ㄦ珦**閵嗗倽顩﹂幒鎺撶叀瀹曗晜绨濈拠椋庢暏 `--no-upx` 閺嬪嫬缂?
閿涘牆甯囩紓鈺佹倵閺嶅牆娲栧┃顖滄箙閸掓壆娈戦弰?UPX 鐟欙絽甯囧鈺嬬礉娑撳秵妲搁惇鐔风杽閸︽澘娼冮敍澶堚偓?

**7z / SFX**閿涙艾鐣奸弬?`7z.sfx` 娑撳秷顕?SFX 闁板秶鐤嗛敍鍧凞irectory` / `RunProgram` 鐞氼偄鎷烽悾銉礆閿?
閸欘亣鍏橀崑姘モ偓灞藉蓟閸戞槒袙閸戦缚鍤滅憴锝呭竾閸栧懌鈧胶鏁ら幋宄板晙閻愰€涚濞喡扳偓宥忕礉閸嬫矮绗夐崚鎷屝掗崢瀣祮閸氼垰濮╅妴?

### 閸欘垰顦查悳鐗堢€?

閼存碍婀版妯款吇 `SOURCE_DATE_EPOCH=0`閿涙艾鎮撴稉鈧禒鑺ョ爱閻?閳?閸氬奔绔存稉?md5閿涘牅鍞禒閿嬫Ц PE 閺冨爼妫块幋鍐插綁閹?1970閿?
閻楀牊婀扮挧鍕爱閵嗕礁濮涢懗钘夋綆娑撳秴褰堣ぐ鍗炴惙閿涘鈧繖KC_REPRODUCIBLE=0` 閸欘垰鍙ч梻顓溾偓?

娑撱倓閲滆箛鍛邦洣閺夆€叉閿涘牏宸辨稉鈧稉宥呭讲閿?026-10-24 鐎圭偞绁撮敍澶涚窗
1. **strip 閸掓澘澹囬張?*閿涘奔绗夐崢鐔锋勾 strip 閳ユ柡鈧?strip 娑撳秴绠撶粵澶涚礉閼?ninja 婢х偤鍣洪妴瀹痮 work to do閵嗗秵妞?
   娑撳秳绱伴柌宥呭毉閺?strip 閻?exe閿涘苯甯崷?strip 娴兼俺顔€鏉╃偠绐囨稉銈嗩偧 md5 娑撳秴鎮撻敍?
2. **閸ュ搫鐣?`SOURCE_DATE_EPOCH`** 閳ユ柡鈧?strip 姒涙顓婚幎?PE TimeDateStamp 閸愭瑦鍨氳ぐ鎾冲閺冨爼妫块妴?

7z 鏉╂顩﹂崝?`-mtm=off -mtc=off -mta=off`閿涘苯鎯侀崚娆忕秺濡楋絽銇旂敮锔芥瀮娴犺埖妞傞梻瀛樺煈閿涘當xe 閻╃鎮撻懓?7z 濮ｅ繑顐兼稉宥呮倱閵?

### 缁俱垻鍤?

- **鐢?`--suffix` 閺冨墎绮锋稉宥堫洬閻?* `KunClient-<ver>.exe` / `.7z` / `-upx.exe` 閳ユ柡鈧?
  闁絾妲哥痪澶哥瑐瀹告彃褰傜敮鍐︹偓浣稿讲閸ョ偞绮撮惃鍕俺閺堫兙鈧?
- UPX / 7z 娑撯偓瀵?*閸忓牆甯囬崚棰佸閺冭埖鏋冩禒?* 閳?閺嶏繝鐛欓敍?1MB 娑?`upx -t` / `7z t` 闁俺绻冮敍澶嗗晪 閸?`mv` 鏉?
  `dist-static/`閵嗕繃PX 閺勵垳娲块幒銉ユ躬閻╊喗鐖ｇ捄顖氱窞娑撳﹤鍟撻惃鍕剁礉娑擃參鈧棁顫﹂弶鈧导姘辨殌娑撳鍤戦惂鎯х摟閼哄倻娈戦崡濠冨灇閸濅緤绱?
  鏉╂瑧顫掑▓瀣€楁稉鈧弮锕侇潶閸欐垹澧楅懘姘拱闁鑵戦敍宀€鏁ら幋铚傜瑓閸掓壆娈戠亸杈ㄦЦ閸?exe閵?
- 閺嬪嫬缂撻崜?*韫囧懘銆忛弻銉︾爱閻焦妲搁崥锕侇潶楠炶泛褰傞弨鐟板З**閳ユ柡鈧梹婀版禒鎾崇氨 `git` 娑撳秷绐￠煪?`src/cpp`
  閿涘潉.gitignore` 閻ц棄鎮曢崡鏇炲涧閺€?`tests/`閿涘绱漙git status` 濮樻瓕绻欓獮鎻掑櫍閿?

```powershell
Get-ChildItem src\cpp -Recurse -Include *.cpp,*.h |
  Where-Object { $_.LastWriteTime -gt $閸╄櫣鍤庨弮鍫曟？ }
```

### 鏉╂劘顢戦崣鍌涙殶閿涘牊甯伴柦?CI 閻㈩煉绱?

| 閸欏倹鏆?| 娴ｆ粎鏁?|
|------|------|
| `--screenshot <path>` | 閸氼垰濮?500ms 閸氬孩鍩呴崶楣冣偓鈧崙?|
| `--page <key>` | 閻╃鎯ら幐鍥х暰妞ょ绱欐俊?`EdlFlash` / `DeviceHome` / `Settings`閿?|
| `--light` / `--dark` | 娑撳顣界憰鍡欐磰閿涘牆鍟?QSettings閿?|
| `KC_NOSTYLE=1` | 閻滎垰顣ㄩ崣姗€鍣洪敍姘崇儲鏉?QSS閿涘牓娈х粋缁樼壉瀵繘妫舵０妯兼畱鐠囧﹥鏌囧鈧崗绛圭礆 |
| `--cli` | 閺冪姴銇?NDJSON 濡€崇础閿涘牅绶垫径鏍劥缁嬪绨禒銉ョ摍鏉╂稓鈻兼す鍗炲З閿?|

## 濞村鐦?

```bash
cd build && ctest --output-on-failure     # 全部测试（39 项）
```

閸掋倖宓佺痪銏㈠殠閿涘牅绗?.NET 閺冩湹鍞稉鈧懛杈剧礆閿涙矮绮犵憴鍕瘱閹恒劌顕遍敍鍦睧FI GPT 鐢啫鐪?/ libsparse / rawprogram 鐠囶厺绠熼敍澶涚礉
**娑撳秴娲栭幎鍕杽閻滄媽绶崙鍝勬彥閻?*閳ユ柡鈧柨鎯侀崚娆忕杽閻滅増鏁奸柨娆愮ゴ鐠囨洑绡冪捄鐔烘絻缂佽￥鈧?

## 閻楀牊婀扮粻锛勬倞

閻楀牊婀伴崣?5 婢跺嫯鎯ら悙鐧哥礄缁俱垻鍤庨敍姘娑擃亞澧楅張顒€褰块崣顏呭鏉炴垝绔存稉顏冮獓閻椻晪绱氶敍?

| # | 閽€鐣屽仯 | 鐠囧瓨妲?|
|---|------|------|
| 1 | `src/cpp/CMakeLists.txt` | `project(KunClient VERSION x.y.z)` |
| 2 | `src/cpp/kc/version.h` | kVersion* 閸ユ稑鐖堕柌?+ kVersionString + kUserAgent |
| 3 | `website/src/lib/data.ts` | `FALLBACK_VERSION.version`閿涘牆鐣肩純鎴濆幑鎼存洖鐫嶇粈鐚寸礆 |
| 4 | 缁惧じ绗?`app_settings.version` | 鏉╂劘顢戦弮璺虹氨閿涘奔绗傜痪鎸庢閻?`.workbuddy/tmp/set_setting.js` |
| 5 | UA 婢?| 濞插墽鏁撻懛?version.h閿涘湚ttpClient 缂佺喍绔村▔銊ュ弳閿涘绱濇稉宥呭礋閻欘剚鏁?|

```bash
node src/cpp/tools/set-version.js 2.1.0.3               # 娑撳顦╅崗銊︽暭
node src/cpp/tools/set-version.js 2.1.0.3 --no-website  # 鏉╀胶些閺堢噦绱扮€规缍?FALLBACK 鐠虹喓鍤庢稉濠傚嚒閸欐垵绔烽悧鍫熸拱鐠?
node src/cpp/tools/set-version.js 2.1.0.3 --dry         # 妫板嫭绱?
```

閳跨媴绗?**鏉╀胶些閺堢喓瀹崇€?*閿涙++ 鐎广垺鍩涚粩顖ょ礄2.0.x閿涘婀崣鎴濈閸撳稄绱濈€规缍?FALLBACK_VERSION 娣囨繃瀵旂痪澶哥瑐
.NET 鐎广垺鍩涚粩顖滄畱閻楀牊婀伴敍?.1.4.x閿涘绱濇稉銈堚偓鍛帒鐠佸憡娈忛弮鏈电瑝閸氬本顒為敍姹?+ 濮濓絽绱￠崣鎴犲閺冭泛鍟€閻劌鍙忛柌蹇斈佸蹇曠埠娑撯偓閵?

## 鐎涙顑佹稉韫箽閹躲倧绱橲trObf閿?

Obfuscar HideStrings 閻?C++ 閺囧じ鍞敍宀冾潌 `kc/security/StrObf.h`閿?

```cpp
#include "kc/security/StrObf.h"
const QString url = KC_STR("https://kunawa.cn", 0x5A);   // 濮ｅ繋閲滅拫鍐暏閻愯宕?key
```

- 缂傛牞鐦ч張?constexpr 闁劕鐡ч懞?XOR閿涘潣ey + 娴ｅ秶鐤嗙化缁樻殶 31閿涘绱?*娴滃矁绻橀崚鍫曞櫡閸欘亝婀佺€靛棙鏋?*閿?
- 闁倻鏁ょ€电钖勯敍姘厵閸氬秲鈧胶顏悙纭呯熅瀵板嫨鈧箒A 閸撳秶绱戠粵澶嬫櫛閹扮喎鐡ч棃銏ゅ櫤閿?
- 瀹告彃鐤勫ù瀣剁礄2026-10-11閿涘绱版稉顓″閺?roundtrip 閴佹挶鈧浇鍤滄担?grep 閺勫孩鏋?0 閸涙垝鑵?閴佹搫绱?
- 鏉╂瑦妲搁幓鎰扮彯闂傘劍顫犳稉宥嗘Ц閸旂姴鐦戠€涳箑鐣ㄩ崗顭掔礄娑?Obfuscar 閸氬瞼楠囬敍澶涚幢
- 棣冩暥 濮ｅ繋閲滈弫蹇斿妳鐎涙娼伴柌蹇曟暏**閻欘剛鐝?key**閿?~255閿涘绱濋崥?key 閸氬本膩瀵繋绱扮悮顐ｅ闁插繗绻曢崢鐔粹偓?

閸欏秷鐨熺拠?閻滎垰顣ㄥΛ鈧ù瀣躬 `kc/security/`閿涙瓙in32 API 閻╃鐨熼敍鍧処sDebuggerPresent` /
`CheckRemoteDebuggerPresent` / `NtQueryInformationProcess`閿涘绱濇稉宥夋付鐟?.NET 閺冩湹鍞惃?P/Invoke 鐏忎浇顥婄仦鍌樷偓?
閺冄冿紦閿涘湏ES 閸愬懎鐡ㄩ崝鐘烘祰 / KUNCLIENT_DEV 閸氬酣妫敍澶嬫Ц .NET 鐟佸懓娴囧Ο鈥崇€锋稉鎾崇潣閿涘瓔++ 瀹搞儳鈻兼稉宥夆偓鍌滄暏閿涙保++ 娓?
閸╄櫣顢呮穱婵囧Б = strip + StrObf + 閸樼喓鏁撻崣宥堢殶鐠囨洏鈧倸鏅㈤悽銊ワ紦瀹告彃鍠呯粵鏍儰閸?**VMProtect**閿?婢瑰厖濞囬悽?vmp"閿涘绱?
閻?`build-release.sh` 閸?strip 娑斿鎮楅懛顏勫З鐠嬪啰鏁?`tools/vmp/protect-vmp.sh` 閸旂姴锛撻敍娑滎嚊鐟欎椒绗呴弬?
閵嗗苯鏅㈡稉姘紦閿涘湸MProtect閿涘鈧秳绔撮懞鍌欑瑢 `tools/vmp/README.md`閵?

## 閸熷棔绗熸竟绛圭礄VMProtect閿?

> 閸愬磭鐡ラ敍姘紦娴ｈ法鏁?VMProtect閵嗗倷绻氶幎銈呮躬 strip 娑斿鎮楅妴浣稿晪閻? md5 娑斿澧犻幍褑顢戦敍灞炬櫊閸欐垵绔烽惃?md5 閸楀啿濮炴竟鍐叉倵娴溠呭⒖閵?

- **閹恒儳鍤庢担宥囩枂**閿涙瓪build-release.sh` 缁?`[5/6]` 濮濄儴鐨熼悽?`tools/vmp/protect-vmp.sh`閵?
- **閸氼垳鏁ら弶鈥叉**閿涘牅琚遍懓鍛寸秷閸忋劍澧犲┑鈧ú浼欑礉閸氾箑鍨棃娆撶帛鐠哄疇绻冮妴浣圭€杞扮瑢閸樼喎鍘涙稉鈧懛杈剧礆閿?
  1. `tools/vmp/VMProtect_Con.exe`閿涘牆鎮庡▔鏇熷房閺夊啰娈戦幒褍鍩楅崣鎵閿涘鈧柡鈧?閺堫剚婧€瑜版挸澧?*閺堫亜鐣ㄧ憗?*閵?
  2. `tools/vmp/KunClient.vmp`閿涘牆婀?VMProtect GUI 娑擃厾鏁撻幋鎰剁礉Input=`dist/KunClient.exe`閵?
     Output=`dist/KunClient.vmp.exe`閿涘鈧?
- **婢惰精瑙︾粵鏍殣**閿涙矮琚遍懓鍛村厴閸︺劋绲?VMProtect 閹躲儵鏁?閳?閺嬪嫬缂?*娑擃厽顒?*閿涘奔绗夐棃娆撶帛閸欐垶婀穱婵囧Б閹存劕鎼ч妴?
- **閸戝棗顦銉╊€?*閿涙俺顫?`tools/vmp/README.md`閿涘湙UI 閹垫挸绱?`dist/KunClient.exe` 閳?鐠?Mode/閸樺缂?濮樻潙宓?
  /鐠佺褰?閳?娣囨繂鐡ㄦ稉?`KunClient.vmp` 閳?閹风柉绀?`VMProtect_Con.exe` 閳?闁插秷绐?`build-release.sh`閿涘鈧?
- **閸忕厧顔愰幀?*閿涙瓘MProtect 娑?MinGW64/SEH 閸忕厧顔愰敍娉倀rip 閸氬孩妫ょ粭锕€褰块崥宥忕礉閹稿婀撮崸鈧弫瀛樻瀮娴犳湹绻氶幎銈呭祮閸欘垬鈧?
- **缁俱垻鍤?*閿涙艾褰傞悧鍫滅瑏閺傞€涚閼峰瓨鐗庢灞间簰閸旂姴锛撻崥搴ｆ畱 `dist/KunClient.exe` 娑撳搫鍣敍娑欑负鏉╂稖娅勯幏鐔峰閼汇儴鍤ф潻鎰攽閺堢喎绱撶敮闈╃礉
  閸?`build-release.sh --no-strip` 閺嬪嫬缂撻獮璺烘躬 GUI 閸楁洜瀚悽?`--screenshot` 閹恒垽鎷℃宀冪槈閵?

## 瀹歌尙鐓￠崸鎴礄2026-10-10/11 鐎圭偞绁村▽澶嬬┅閿?

1. **`QStringLiteral()` 娑撳秷鍏橀崠?constexpr 閸欐﹢鍣?*閳ユ柡鈧柨鐣憰浣圭湴缂傛牞鐦ч張鐔风摟闂堛垽鍣洪妴鍌滄暏
   `QString::fromLatin1(kc::kVersionString)`閵?
2. **閼奉亜鐣炬稊澶嬪付娴?setStyleSheet + changeEvent 閸ョ偟浜?= 閺冪娀妾洪柅鎺戠秺閿涘牊鐖ゅ┃銏犲毉 0xC00000FD閿?*閵?
   `applyTheme()` 闁?setStyleSheet 娴兼艾鎮撳銉﹀闁?StyleChange 閳?changeEvent 閳?applyTheme閳?
   韫囧懘銆忛崝鐘诲櫢閸忋儱鐣ч崡顐礄NotificationBar / PageHeaderBar 瀹歌弓鎱ㄩ敍灞炬煀閹貉傛閻撗冧粵閿涘鈧?
3. **Qt DLL 韫囧懘銆忛崥灞剧爱**閿涙瓬uild/ 闁插本璐╅悽銊ｂ偓瀛瞁T-EDL 閺冄囧劥缂?DLL閵?閵嗗ingw64 閺?DLL閵?
   娴兼艾濮炴潪钘夈亼鐠愩儻绱檈xit 127 / STATUS_閸忋儱褰涢悙瑙勬弓閹垫儳鍩岄敍澶堚偓鍌欑瀵板鏆ｇ紒鍕矤 mingw64/bin 婢跺秴鍩楅妴?
4. **EdlWorker 娓氭繆绂?QSerialPort**閿涙c-core-tests 閸欘亪鎽?Qt6::Core閿涘奔绗夌憰浣瑰Ω
   transport/protocol/app 閻ㄥ嫭绨崰鍌滅舶鐎瑰喛绱機MakeLists 闁?EDL_CORE_SOURCES 娑?
   EDL_FULL_SOURCES 娑撱倕鐪扮亸杈ㄦЦ娑撶儤顒濋幏鍡欐畱閿涘鈧?
5. **楠炶泛褰傜捄鎴滆⒈娑?ninja 娴兼碍鎸掗柨?*閿涘潚ailed recompaction: Permission denied閿涘鈧柡鈧?
   build-release.sh 閻劎瀚粩?build-release/ 閻╊喖缍嶇憴鍕缉閿涙稒澧滈崝銊︾€鐑樻閸掝偄鎮撻弮璺虹磻娑撱倓閲滈妴?
6. **EmbeddedResource / const string 濞夊嫭绱￠崚銈嗗祦閸欘亪鈧倻鏁?.NET**閿涙保++ 娓氀呯搼娴犲嘲鍨介幑顔芥Ц
   `strings`/grep 娴溠呭⒖ 0 閸涙垝鑵戦敍鍦玹rObf 妤犲矁鐦夐懘姘拱閻ㄥ嫬褰涘鍕剁礆閵?

## 鏉╀胶些閻樿埖鈧緤绱?026-10-11閿?

| 鐏?| 閻樿埖鈧?|
|----|------|
| EDL 瀵洘鎼搁敍鍦玜hara/Firehose/GPT/Sparse/DynamicSuper/VIP閿?| 閴?閸樼喐鐗辨径宥囨暏閿涘澃wt::edl 闂嗚埖鏁奸崝顭掔礆 |
| 閺冪姴銇?CLI閿涘湤DJSON閿?| 閴?閸樼喐鐗辨径宥囨暏 |
| config / net / auth / security / update / tools / devices | 閴?瀹歌尙些濡炲稄绱檏c::閿?|
| UI 濡楀棙鐏﹂敍鍦inShell + 娑撳顣?閸斻劍鏅?閺冦儱绻?闁氨鐓?鏉╂稑瀹抽敍?| 閴?瀹歌尙些濡?|
| 妞ょ敻娼伴敍娆磂viceHome / EdlFlash閿涘牆绁?SWT-EDL 閸忋劌濮涢懗鏂ょ礆 | 閴?閸欘垳鏁?|
| 閸忔湹缍?14 妞?+ 12 鐎电鐦藉?| 閳?閸楃姳缍呴敍鍦aceholderPage閿涘绱濋柅鎰般€夌粔缁橆槻娑?|
