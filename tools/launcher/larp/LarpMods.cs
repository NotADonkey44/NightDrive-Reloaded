using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

// Native larp mods and VISE management for the Night Drive launcher.
//
// Two different "mods" mechanisms live here, and they must not be confused:
//
//  * larp's own native loader reads every .dll and .asi file directly inside
//    %LOCALAPPDATA%\larp\mods (vendor/larp/apps/larp/src/mods.rs, load_mods). That
//    folder is the same for every runtime build, so it is Night Drive's stable user
//    mods root: nothing has to be copied into a runtime folder for these to load.
//    A disabled mod is renamed to <name>.off. larp tests the file extension
//    (has_ext) and ignores anything that is not .dll/.asi, so renaming back is the
//    whole of "enable".
//
//  * VISE (https://github.com/letilav0/VISE, MIT) is a separate optional program
//    the player installs from its own official release. Its Windows loader is the
//    xinput1_4.dll proxy placed beside larp.exe (adapters/xinput1_4/proxy.cpp):
//    larp statically imports XInputGetState/XInputSetState, so Windows loads the
//    proxy at process start, and the proxy loads vise_core.dll from its own folder
//    and runs vise_core_bootstrap(folder). Night Drive extracts its runtime into a
//    per-build folder that a larp update replaces (LarpRuntimeStore.Resolve), so
//    VISE is installed once into a stable folder and its files are copied next to
//    larp.exe before Play.
//
// The official installer is the only thing that writes the VISE installation.
// This helper verifies the user-chosen extracted bundle, runs the bundled
// Install-VISE.cmd non-interactively, and then mirrors the installed files into
// the runtime folder. It never re-implements the installer's layout, backup or
// rollback rules, and it never downloads anything: the UI shows ReleasesUrl and
// takes an extracted folder.
internal static class LarpMods {
    // larp reads this exact folder name (%LOCALAPPDATA%\larp\mods, mods.rs load_mods).
    internal const string ModsFolderName="mods";
    internal const string DisabledSuffix=".off";

    // The official release page. There is deliberately no download code here.
    internal const string ReleasesUrl="https://github.com/letilav0/VISE/releases/latest";

    // ----------------------------------------------------------------------
    // Native mods (larp's own loader, %LOCALAPPDATA%\larp\mods)
    // ----------------------------------------------------------------------

    // The stable user mods root. localAppData exists so tests use a scratch folder.
    internal static string ModsRoot(string localAppData=null) {
        string root=string.IsNullOrWhiteSpace(localAppData)
            ?Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData)
            :localAppData;
        if(string.IsNullOrWhiteSpace(root))throw new InvalidOperationException("Cannot locate the local app data folder that holds larp's mods folder.");
        return Path.Combine(root,"larp",ModsFolderName);
    }

    internal sealed class ModsView {
        internal string Root;
        internal string[] Enabled=new string[0];
        internal string[] Disabled=new string[0];
        // A name present both as <name> and <name>.off. larp would load the enabled
        // one, and a toggle could not tell which copy is meant, so it is reported
        // rather than resolved.
        internal string[] Conflicts=new string[0];
        // Files that are links/junctions or carry a name Windows scripts and larp should
        // not be asked to load. They are listed and never touched.
        internal string[] Unsafe=new string[0];
    }

    // Lists the .dll/.asi mods in root (top level only, as larp's loader does),
    // split into enabled and .off-disabled. Never creates the folder and never
    // follows a link.
    internal static ModsView Enumerate(string root) {
        string full=FullDir(root);
        var view=new ModsView {Root=full};
        if(!Directory.Exists(full))return view;
        if(IsReparse(full))throw new InvalidOperationException("The larp mods folder cannot be a link or junction: "+full);
        var enabled=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        var disabled=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        var unsafeNames=new List<string>();
        foreach(string entry in Directory.EnumerateFiles(full)) {
            string name=Path.GetFileName(entry);
            if(IsReparse(entry)) {unsafeNames.Add(name);continue;}
            if(name.EndsWith(DisabledSuffix,StringComparison.OrdinalIgnoreCase)) {
                string mod=name.Substring(0,name.Length-DisabledSuffix.Length);
                if(!HasModExtension(mod))continue;
                if(!SafeModName(mod)) {unsafeNames.Add(name);continue;}
                disabled[mod]=mod;
            } else if(HasModExtension(name)) {
                if(!SafeModName(name)) {unsafeNames.Add(name);continue;}
                enabled[name]=name;
            }
        }
        var conflicts=new List<string>();
        var on=new List<string>();
        var off=new List<string>();
        foreach(var pair in enabled) {if(disabled.ContainsKey(pair.Key))conflicts.Add(pair.Value);else on.Add(pair.Value);}
        foreach(var pair in disabled) if(!enabled.ContainsKey(pair.Key))off.Add(pair.Value);
        on.Sort(StringComparer.OrdinalIgnoreCase);
        off.Sort(StringComparer.OrdinalIgnoreCase);
        conflicts.Sort(StringComparer.OrdinalIgnoreCase);
        unsafeNames.Sort(StringComparer.OrdinalIgnoreCase);
        view.Enabled=on.ToArray();
        view.Disabled=off.ToArray();
        view.Conflicts=conflicts.ToArray();
        view.Unsafe=unsafeNames.ToArray();
        return view;
    }

    // Enables or disables one mod by renaming <name> <-> <name>.off. Returns true when
    // the file was renamed. Refuses a name that exists in both states, a link, or
    // anything that is not a plain .dll/.asi file name.
    internal static bool SetEnabled(string root,string modFileName,bool enabled) {
        if(!SafeModName(modFileName))throw new ArgumentException("Expected a plain .dll or .asi file name (for example MyMod.asi), got: "+modFileName,modFileName is null?"modFileName":"modFileName");
        string full=FullDir(root);
        if(!Directory.Exists(full))throw new DirectoryNotFoundException("The larp mods folder does not exist: "+full);
        if(IsReparse(full))throw new InvalidOperationException("The larp mods folder cannot be a link or junction: "+full);
        string active=Path.Combine(full,modFileName),disabled=active+DisabledSuffix;
        foreach(string path in new[] {active,disabled}) {
            if(Directory.Exists(path))throw new IOException("Expected a file but found a folder: "+path);
            if(File.Exists(path)&&IsReparse(path))throw new IOException("Refusing to rename a linked mod file: "+path);
        }
        bool hasActive=File.Exists(active),hasDisabled=File.Exists(disabled);
        if(hasActive&&hasDisabled)throw new InvalidOperationException("Both "+modFileName+" and "+modFileName+DisabledSuffix+" exist in "+full+". Keep one copy before toggling this mod.");
        if(enabled) {
            if(hasActive)return false;
            if(!hasDisabled)throw new FileNotFoundException("No mod named "+modFileName+" (or "+modFileName+DisabledSuffix+") in "+full,disabled);
            File.Move(disabled,active);
            return true;
        }
        if(hasDisabled)return false;
        if(!hasActive)throw new FileNotFoundException("No mod named "+modFileName+" (or "+modFileName+DisabledSuffix+") in "+full,active);
        File.Move(active,disabled);
        return true;
    }

    // Flips a mod and returns its new enabled state.
    internal static bool Toggle(string root,string modFileName) {
        var view=Enumerate(root);
        if(view.Conflicts.Contains(modFileName,StringComparer.OrdinalIgnoreCase))
            throw new InvalidOperationException("Both "+modFileName+" and "+modFileName+DisabledSuffix+" exist. Resolve the duplicate before toggling.");
        bool wasEnabled=view.Enabled.Contains(modFileName,StringComparer.OrdinalIgnoreCase);
        SetEnabled(root,modFileName,!wasEnabled);
        return !wasEnabled;
    }

    static bool HasModExtension(string name) {
        return name.EndsWith(".dll",StringComparison.OrdinalIgnoreCase)||name.EndsWith(".asi",StringComparison.OrdinalIgnoreCase);
    }

    static bool SafeModName(string name) {
        if(string.IsNullOrEmpty(name)||name.Length>200)return false;
        if(!HasModExtension(name))return false;
        if(name.IndexOfAny(Path.GetInvalidFileNameChars())>=0)return false;
        if(name.IndexOfAny(new[] {'/','\\',':'})>=0)return false;
        if(name.EndsWith(" ",StringComparison.Ordinal)||name.EndsWith(".",StringComparison.Ordinal))return false;
        return SafeNameStem(name);
    }

    // ----------------------------------------------------------------------
    // Shared path / hashing helpers
    // ----------------------------------------------------------------------

    static readonly string[] ReservedNames={"CON","PRN","AUX","NUL"};

    static bool SafeNameStem(string name) {
        string stem=name.Split('.')[0];
        // A leading-dot name (.disabled, .vise-old-…) has an empty stem; Windows allows it
        // and VISE uses it for its disabled folder, so only the device names matter there.
        if(stem.Length==0)return name.Length>1&&name[0]=='.';
        string upper=stem.ToUpperInvariant();
        if(ReservedNames.Contains(upper))return false;
        if(stem.Length==4&&(upper.StartsWith("COM",StringComparison.Ordinal)||upper.StartsWith("LPT",StringComparison.Ordinal))&&upper[3]>='1'&&upper[3]<='9')return false;
        return true;
    }

    static string FullDir(string path) {
        if(string.IsNullOrWhiteSpace(path))throw new ArgumentException("A folder path is required.","path");
        string full=Path.GetFullPath(path);
        return full.Length>3?full.TrimEnd(Path.DirectorySeparatorChar,Path.AltDirectorySeparatorChar):full;
    }

    static bool IsReparse(string path) {
        return (File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0;
    }

    static bool Inside(string candidate,string folder) {
        string dir=FullDir(folder),full=Path.GetFullPath(candidate);
        string prefix=dir.EndsWith(Path.DirectorySeparatorChar.ToString(),StringComparison.Ordinal)?dir:dir+Path.DirectorySeparatorChar;
        return full.StartsWith(prefix,StringComparison.OrdinalIgnoreCase);
    }

    static string Hash(string file) {
        using(var sha=SHA256.Create())
        using(var stream=File.OpenRead(file))
            return Hex(sha.ComputeHash(stream));
    }

    static string Hex(byte[] bytes) {
        return BitConverter.ToString(bytes).Replace("-","").ToLowerInvariant();
    }

    static bool IsSha256Hex(string text) {
        if(text==null||text.Length!=64)return false;
        foreach(char c in text)if(!Uri.IsHexDigit(c))return false;
        return true;
    }

    // Forward-slash relative path with no traversal, drive, control or Windows-illegal
    // characters. The same rule guards SHA256SUMS.txt entries, manifest entries and
    // every file name this helper copies.
    static bool SafeRelative(string rel) {
        if(string.IsNullOrEmpty(rel)||rel.Length>240)return false;
        if(rel.IndexOf('\\')>=0||rel.StartsWith("/",StringComparison.Ordinal))return false;
        foreach(char c in rel)if(c<0x20||c==0x7f||c==':')return false;
        foreach(string part in rel.Split('/')) {
            if(string.IsNullOrEmpty(part)||part=="."||part=="..")return false;
            if(part.EndsWith(" ",StringComparison.Ordinal)||part.EndsWith(".",StringComparison.Ordinal))return false;
            if(part.IndexOfAny(Path.GetInvalidFileNameChars())>=0)return false;
            if(!SafeNameStem(part))return false;
        }
        return true;
    }

    // ----------------------------------------------------------------------
    // VISE
    // ----------------------------------------------------------------------

    // VISE is optional and user-installed. The launcher only verifies the extracted
    // official bundle, runs its installer into a stable folder, and mirrors the
    // result beside larp.exe before Play.
    internal static class Vise {
        const string BundleManifestName="vise-bundle.json";
        const string ChecksumListName="SHA256SUMS.txt";
        const string InstallerName="Install-VISE.cmd";
        const string InstallRecordName=".vise-install-manifest.json";
        const string BundleSchema="vise.bundle_manifest.v1";
        const string SyncManifestName=".vise-sync-manifest.txt";
        const string SyncManifestHeader="nightdrive-vise-sync 1";
        const string ProxyName="xinput1_4.dll";
        const string CoreName="vise_core.dll";

        // The proxy reads this flag in is_env_flag_enabled/should_skip_core_bootstrap_env
        // (adapters/xinput1_4/proxy.cpp): anything except 0/false/off/no skips loading
        // vise_core.dll. VISE_DISABLE_BOOTSTRAP is an accepted alias.
        internal const string NoBootstrapVariable="VISE_XINPUT_NO_BOOTSTRAP";

        // Files copied next to larp.exe. Everything else in the VISE folder (installer,
        // docs, licences, tools, its own larp.exe or shader folder if one ever appears)
        // is left where it is.
        static readonly string[] TopLevelAllowed={
            ProxyName,ProxyName+".off","xinput1_4_orig.dll",
            CoreName,"ViceHook.dll","ViceHook.ini","vise.ini",BundleManifestName
        };
        // licenses/ travels with the binaries: VISE is MIT and its notices belong beside
        // the copies of its files.
        static readonly string[] FolderAllowed={"profiles/","plugins/","scripts/","mods/","packages/","licenses/"};
        static readonly string[] GuardFiles={"larp.exe",ProxyName,ProxyName+".off","xinput1_4_orig.dll",CoreName,"ViceHook.dll"};
        static readonly HashSet<string> VendorFolders=new HashSet<string>(StringComparer.Ordinal){
            "d3d12","dlss","fsr","dittosr","sdl","streamline","nvidia-sdk","amd-sdk","larp-vendor","runtime","larp-runtimes"
        };
        // Folders a redirected plugins_dir/scripts_dir must never point into: Night
        // Drive's own runtime/vendor folders, the replacement-shader tree and VISE's own
        // non-runtime folders. VISE would let vise.ini name them, but copying or capturing
        // them as "plugin" state would sweep game or installer files in and out of the
        // runtime folder, so they are refused instead.
        static readonly string[] ProtectedAreaRoots={"profiles","packages","licenses","tools","optional","docs","sdk"};
        static bool ProtectedCustomRoot(string first) {
            return VendorFolders.Contains(first)||first.Equals("shader-replace",StringComparison.OrdinalIgnoreCase)
                ||ProtectedAreaRoots.Contains(first,StringComparer.OrdinalIgnoreCase);
        }

        // ------------------------------------------------------------------
        // Locations and state
        // ------------------------------------------------------------------

        // Stable VISE folder under the launcher's per-user root
        // (%LOCALAPPDATA%\Victory Launcher\vise). Kept apart from the content-hashed
        // runtime folders, which a larp update replaces.
        internal static string Home(string appRoot) {
            return Path.Combine(FullDir(appRoot),"vise");
        }

        internal static bool IsInstalled(string viseHome) {
            try {
                string home=FullDir(viseHome);
                if(!Directory.Exists(home)||IsReparse(home))return false;
                return File.Exists(Path.Combine(home,CoreName))&&
                    (File.Exists(Path.Combine(home,ProxyName))||File.Exists(Path.Combine(home,ProxyName+".off")));
            } catch(IOException) {return false;} catch(UnauthorizedAccessException) {return false;} catch(ArgumentException) {return false;}
        }

        // True when the proxy is installed and not renamed to .off.
        internal static bool ProxyEnabled(string viseHome) {
            string home=FullDir(viseHome);
            bool on=File.Exists(Path.Combine(home,ProxyName)),off=File.Exists(Path.Combine(home,ProxyName+".off"));
            return on&&!off;
        }

        // True when the runtime folder beside larp.exe carries an active proxy, so the
        // next launch would load VISE.
        internal static bool IsRuntimeActive(string runtimeDir) {
            string dir=FullDir(runtimeDir);
            return File.Exists(Path.Combine(dir,ProxyName))&&File.Exists(Path.Combine(dir,CoreName));
        }

        // VISE cannot be switched off by deleting files (a player's mods and settings must
        // survive); the proxy is told to skip its bootstrap instead. Call with active=false
        // for a disabled install and for pipeline-preparation runs, which should not load
        // VISE hooks. Applying active=true removes the variable so the proxy loads again.
        internal static void ApplyEnvironment(ProcessStartInfo plan,bool active) {
            if(plan==null)throw new ArgumentNullException("plan");
            if(active)plan.EnvironmentVariables.Remove(NoBootstrapVariable);
            else plan.EnvironmentVariables[NoBootstrapVariable]="1";
        }

        // ------------------------------------------------------------------
        // Bundle verification (before any code from the bundle runs)
        // ------------------------------------------------------------------

        internal sealed class Bundle {
            internal string Directory;
            internal string Version;
            internal string EntryProxy;
            internal string CoreLibrary;
            internal string InstallerPath;
            internal string[] BundledPlugins=new string[0];
            internal string[] CompatLibraries=new string[0];
            internal string[] PreservedUserFiles=new string[0];
            internal string[] ChecksummedFiles=new string[0];
            // False when SHA256SUMS.txt does not list Install-VISE.cmd itself, so the
            // checksum list cannot vouch for the installer code that would run.
            internal bool InstallerChecksummed;
        }

        // Validates an extracted official VISE Runner Bundle without running anything:
        // the manifest identifies the xinput1_4 runner bundle, every checksum entry is a
        // safe relative path, every file on disk matches its checksum, no required file
        // lacks a checksum, and the layout VISE needs is present.
        internal static Bundle VerifyBundle(string bundleDir) {
            string dir=FullDir(bundleDir);
            if(!Directory.Exists(dir))throw new DirectoryNotFoundException("The VISE bundle folder was not found: "+dir+".");
            if(IsReparse(dir))throw new InvalidDataException("Refusing to read a VISE bundle through a link or junction: "+dir+".");
            string manifestPath=Path.Combine(dir,BundleManifestName),checksumPath=Path.Combine(dir,ChecksumListName);
            if(!File.Exists(manifestPath))throw new InvalidDataException("This folder is not a VISE Runner Bundle: "+BundleManifestName+" is missing from "+dir+". Extract the official ZIP into its own empty folder and select that folder.");
            if(!File.Exists(checksumPath))throw new InvalidDataException(ChecksumListName+" is missing from "+dir+". Only a complete, unmodified official VISE Runner Bundle can be installed. Download it from "+ReleasesUrl+".");
            foreach(string entry in Directory.EnumerateFileSystemEntries(dir,"*",SearchOption.AllDirectories))
                if(IsReparse(entry))throw new InvalidDataException("Refusing to follow a link inside the VISE bundle: "+entry+".");

            var expected=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            foreach(string line in File.ReadLines(checksumPath)) {
                if(string.IsNullOrWhiteSpace(line))continue;
                var match=System.Text.RegularExpressions.Regex.Match(line,"^([0-9a-fA-F]{64}) [ *](.+)$");
                if(!match.Success)throw new InvalidDataException("Invalid entry in "+ChecksumListName+": "+line+".");
                string rel=match.Groups[2].Value.Replace('\\','/');
                if(!SafeRelative(rel))throw new InvalidDataException("Unsafe path in "+ChecksumListName+": "+rel+".");
                if(expected.ContainsKey(rel))throw new InvalidDataException("Duplicate "+ChecksumListName+" entry for "+rel+".");
                expected[rel]=match.Groups[1].Value.ToLowerInvariant();
            }

            var matched=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach(string file in Directory.EnumerateFiles(dir,"*",SearchOption.AllDirectories)) {
                string rel=Path.GetRelativePath(dir,file).Replace('\\','/');
                if(rel.Equals(ChecksumListName,StringComparison.OrdinalIgnoreCase))continue;
                if(!SafeRelative(rel))throw new InvalidDataException("Unsafe path in the VISE bundle: "+rel+".");
                string want;
                if(!expected.TryGetValue(rel,out want)) {
                    if(RequiredArea(rel))throw new InvalidDataException(ChecksumListName+" has no checksum for "+rel+". This bundle is incomplete or has extra files mixed into it. Extract the official ZIP into its own empty folder.");
                    continue;
                }
                string actual=Hash(file);
                if(!actual.Equals(want,StringComparison.Ordinal))throw new InvalidDataException(ChecksumListName+" mismatch for "+rel+": the file is not the one the bundle lists. Download the bundle again from "+ReleasesUrl+".");
                matched.Add(rel);
            }
            var missing=expected.Keys.Where(rel=>!matched.Contains(rel)).OrderBy(rel=>rel,StringComparer.Ordinal).ToArray();
            if(missing.Length>0)throw new InvalidDataException("Files listed in "+ChecksumListName+" are missing from the bundle: "+string.Join(", ",missing)+". Extract the complete ZIP (antivirus may also have removed a file) and retry.");

            var bundle=new Bundle {
                Directory=dir,InstallerPath=Path.Combine(dir,InstallerName),
                ChecksummedFiles=matched.OrderBy(rel=>rel,StringComparer.Ordinal).ToArray(),
                InstallerChecksummed=matched.Contains(InstallerName)
            };

            using(var document=JsonDocument.Parse(File.ReadAllText(manifestPath))) {
                var root=document.RootElement;
                if(root.ValueKind!=JsonValueKind.Object)throw new InvalidDataException(BundleManifestName+" is not a JSON object.");
                string schema=StringProperty(root,"schema"),platform=StringProperty(root,"platform"),version=StringProperty(root,"version");
                string entryProxy=StringProperty(root,"entry_proxy"),coreLibrary=StringProperty(root,"core_library");
                if(schema!=BundleSchema)throw new InvalidDataException(BundleManifestName+" has schema '"+schema+"', expected '"+BundleSchema+"'. It is not a VISE Runner Bundle manifest this launcher understands.");
                if(!string.Equals(platform,"windows-x64",StringComparison.Ordinal))throw new InvalidDataException(BundleManifestName+" is for platform '"+platform+"', not windows-x64. Select the Windows x64 runner bundle.");
                if(string.IsNullOrEmpty(entryProxy)) {
                    if(root.TryGetProperty("entry_hook",out _))throw new InvalidDataException("This is the VISE Kelvaroq/Coroq hook bundle, not the runner bundle Night Drive needs. Select the VISE-Runner-Bundle-*-windows-x64 folder whose manifest lists entry_proxy xinput1_4.dll.");
                    throw new InvalidDataException(BundleManifestName+" does not name an entry proxy; it is not a VISE Runner Bundle.");
                }
                if(!string.Equals(entryProxy,ProxyName,StringComparison.Ordinal))throw new InvalidDataException(BundleManifestName+" names '"+entryProxy+"' as the entry proxy, but Night Drive needs the "+ProxyName+" runner bundle.");
                if(!string.Equals(coreLibrary,CoreName,StringComparison.Ordinal))throw new InvalidDataException(BundleManifestName+" names '"+coreLibrary+"' as the core library, expected "+CoreName+".");
                if(string.IsNullOrWhiteSpace(version))throw new InvalidDataException(BundleManifestName+" has no version.");
                bundle.Version=version;bundle.EntryProxy=entryProxy;bundle.CoreLibrary=coreLibrary;
                bundle.BundledPlugins=StringArray(root,"bundled_plugins",matched);
                bundle.CompatLibraries=StringArray(root,"compat_libraries",matched);
                bundle.PreservedUserFiles=StringArray(root,"preserved_user_files",null);
                foreach(string plugin in bundle.BundledPlugins)
                    if(!plugin.StartsWith("plugins/",StringComparison.Ordinal)||!plugin.EndsWith(".asi",StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException(BundleManifestName+" lists a bundled plugin outside plugins/: "+plugin+".");
            }

            if(!matched.Contains(ProxyName)||!matched.Contains(CoreName))
                throw new InvalidDataException(ChecksumListName+" has no checksum for required VISE file "+(matched.Contains(ProxyName)?CoreName:ProxyName)+".");
            if(!File.Exists(bundle.InstallerPath))
                throw new InvalidDataException(InstallerName+" is missing from the VISE bundle. Extract the complete ZIP into its own empty folder.");
            string profiles=Path.Combine(dir,"profiles");
            if(!Directory.Exists(profiles)||!Directory.EnumerateFiles(profiles,"*.json").Any())
                throw new InvalidDataException("The VISE bundle has no profiles/*.json; VISE cannot identify the title without them.");
            foreach(string folder in new[] {"plugins","scripts"})
                if(!Directory.Exists(Path.Combine(dir,folder)))
                    throw new InvalidDataException("The VISE bundle is missing its "+folder+"/ folder. Extract the complete VISE Runner Bundle ZIP.");
            return bundle;
        }

        static bool RequiredArea(string rel) {
            if(rel.Equals(ProxyName,StringComparison.OrdinalIgnoreCase)||rel.Equals(CoreName,StringComparison.OrdinalIgnoreCase)||
                rel.Equals("ViceHook.dll",StringComparison.OrdinalIgnoreCase)||rel.Equals("vise.ini",StringComparison.OrdinalIgnoreCase)||
                rel.Equals(BundleManifestName,StringComparison.OrdinalIgnoreCase))return true;
            foreach(string prefix in new[] {"profiles/","plugins/","scripts/","mods/","tools/"})
                if(rel.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))return true;
            return false;
        }

        static string StringProperty(JsonElement root,string name) {
            JsonElement value;
            if(!root.TryGetProperty(name,out value)||value.ValueKind!=JsonValueKind.String)return null;
            return value.GetString();
        }

        static string[] StringArray(JsonElement root,string name,HashSet<string> mustBeChecksummed) {
            JsonElement value;
            if(!root.TryGetProperty(name,out value)||value.ValueKind==JsonValueKind.Null)return new string[0];
            if(value.ValueKind!=JsonValueKind.Array)throw new InvalidDataException(BundleManifestName+" field '"+name+"' is not a list.");
            var result=new List<string>();
            foreach(var item in value.EnumerateArray()) {
                if(item.ValueKind!=JsonValueKind.String)throw new InvalidDataException(BundleManifestName+" field '"+name+"' contains a non-string entry.");
                string rel=item.GetString().Replace('\\','/');
                string trimmed=rel.EndsWith("/",StringComparison.Ordinal)?rel.Substring(0,rel.Length-1):rel;
                if(!SafeRelative(trimmed))throw new InvalidDataException("Unsafe path in "+BundleManifestName+" field '"+name+"': "+rel+".");
                if(mustBeChecksummed!=null&&!mustBeChecksummed.Contains(trimmed))
                    throw new InvalidDataException(BundleManifestName+" lists "+trimmed+" but "+ChecksumListName+" has no verified entry for it.");
                result.Add(rel);
            }
            return result.ToArray();
        }

        // ------------------------------------------------------------------
        // Installing: the official Install-VISE.cmd does the writing
        // ------------------------------------------------------------------

        internal sealed class InstallResult {
            internal string ViseHome;
            internal string Version;
            internal int ExitCode;
            internal bool InstallerChecksummed;
            internal bool ProxyEnabled;
            internal int InstalledFiles;
            internal bool RunnerCopyRemoved;
            // licenses/* entries copied from the checksummed bundle after the official
            // installer succeeds (it does not copy them itself), and entries kept unchanged
            // because the player's copy differs.
            internal string[] Notices=new string[0];
            internal string[] NoticesKept=new string[0];
            internal string[] Preserved=new string[0];
            internal string Output;
        }

        // cmd.exe does not parse its own command line the way ProcessStartInfo.ArgumentList
        // quotes arguments: a probe with a folder containing a space showed cmd taking the
        // first word as the script and reporting "'Q:\...\a' is not recognized". cmd's
        // documented form /s /c ""script" args" strips exactly one outer pair of quotes and
        // keeps the quoted path intact. '%' expands even inside quotes, so a path carrying
        // it cannot be passed literally and is rejected rather than mangled.
        static void CheckCmdArgument(string path,string label) {
            if(path.IndexOf('"')>=0||path.IndexOf('%')>=0||path.IndexOfAny(new[] {'\r','\n','\0'})>=0)
                throw new ArgumentException(label+" contains a character a Windows command script cannot take literally ('\"' or '%'): "+path+". Move the folder to a simpler path and retry.");
        }

        // The non-interactive installer command. No inherited VISE_* variables reach it,
        // so the official default menu choice is used and no local VISE_MENU or kerosene
        // override in the player's environment changes what gets installed.
        internal static ProcessStartInfo BuildInstallerPlan(Bundle bundle,string viseHome) {
            if(bundle==null)throw new ArgumentNullException("bundle");
            string target=FullDir(viseHome);
            CheckCmdArgument(bundle.Directory,"The VISE bundle folder path");
            CheckCmdArgument(target,"The VISE folder path");
            CheckCmdArgument(bundle.InstallerPath,"The installer path");
            var plan=new ProcessStartInfo("cmd.exe") {
                Arguments="/d /s /c \"\""+bundle.InstallerPath+"\" /install \""+target+"\"\"",
                WorkingDirectory=bundle.Directory,UseShellExecute=false,RedirectStandardInput=true,
                RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true
            };
            foreach(string key in plan.EnvironmentVariables.Keys.Cast<string>().Where(key=>key.StartsWith("VISE_",StringComparison.OrdinalIgnoreCase)).ToArray())
                plan.EnvironmentVariables.Remove(key);
            return plan;
        }

        static int RunInstaller(ProcessStartInfo plan,Action<string> progress,List<string> tail) {
            using(var child=new Process {StartInfo=plan}) {
                object gate=new object();
                Action<string> line=text=> {
                    if(text==null)return;
                    lock(gate) {tail.Add(text);if(tail.Count>60)tail.RemoveAt(0);}
                    progress(text);
                };
                child.OutputDataReceived+=(sender,args)=>line(args.Data);
                child.ErrorDataReceived+=(sender,args)=>line(args.Data);
                child.Start();
                // Closing stdin means any unexpected prompt receives end-of-file instead of
                // waiting forever; /install is not supposed to prompt.
                child.StandardInput.Close();
                child.BeginOutputReadLine();
                child.BeginErrorReadLine();
                child.WaitForExit();
                return child.ExitCode;
            }
        }

        static string ExplainExit(int code) {
            switch(code) {
                case 1:return "The VISE installer reported an error; its own messages above say what failed.";
                case 2:return "The VISE bundle is incomplete: xinput1_4.dll or vise_core.dll is missing next to Install-VISE.cmd. Extract the whole ZIP again (antivirus may also have quarantined a file) and retry.";
                case 3:return "The VISE installer found a runner still running from the VISE folder or a file it could not write. Close Night Drive and retry.";
                default:return "The VISE installer exited with code "+code+".";
            }
        }

        // Runs the official installer into the stable VISE folder, from a user-chosen
        // extracted official bundle. Blocking: call InstallViseAsync from the UI.
        //
        // runtimeExe is the verified larp.exe inside the Night Drive runtime folder
        // (LarpRuntimeStore.Resolve). It is copied into the VISE folder only so the
        // installer's runner detection sees a runner there, and it is never started.
        //
        // allowUncheckedInstaller accepts running an Install-VISE.cmd that the bundle's
        // SHA256SUMS.txt does not cover. With it false (the default) such a bundle is
        // refused, because the checksums then say nothing about the code that would run.
        internal static InstallResult InstallVise(string bundleDir,string viseHome,string runtimeExe,Action<string> progress=null,bool allowUncheckedInstaller=false) {
            progress=progress??(_=>{});
            var bundle=VerifyBundle(bundleDir);
            if(!bundle.InstallerChecksummed&&!allowUncheckedInstaller)
                throw new InvalidDataException("The bundle's "+ChecksumListName+" does not cover "+InstallerName+" itself, so the checksums cannot vouch for the installer code that would run. Only use a bundle downloaded from the official VISE releases page ("+ReleasesUrl+"). Set allowUncheckedInstaller only after telling the player they are trusting the bundle's installer code.");

            string home=FullDir(viseHome);
            string runtime=Path.GetFullPath(runtimeExe);
            if(!File.Exists(runtime))throw new FileNotFoundException("The Night Drive runtime was not found ("+runtime+"). Prepare the runtime before installing VISE.",runtime);
            if(!Path.GetFileName(runtime).Equals("larp.exe",StringComparison.OrdinalIgnoreCase))throw new InvalidOperationException("VISE is installed against the larp runtime executable, not "+Path.GetFileName(runtime)+".");
            if(IsReparse(runtime))throw new InvalidDataException("Refusing to read a linked runtime executable: "+runtime+".");
            string runtimeDir=FullDir(Path.GetDirectoryName(runtime));
            if(home.Equals(runtimeDir,StringComparison.OrdinalIgnoreCase)||Inside(home,runtimeDir)||Inside(runtimeDir,home)||Inside(home,bundle.Directory)||Inside(bundle.Directory,home))
                throw new InvalidOperationException("Choose separate folders for the VISE installation, the extracted VISE bundle and the Night Drive runtime. Each must sit outside the other two: "+home+", "+bundle.Directory+", "+runtimeDir+".");

            Directory.CreateDirectory(home);
            if(IsReparse(home))throw new InvalidDataException("Refusing to install VISE into a link or junction: "+home+".");

            var preserved=SnapshotPreserved(home,bundle.ChecksummedFiles);
            foreach(string rel in preserved.Keys)progress("Keeping existing "+rel+" in the VISE folder.");

            // The installer detects the runner by a larp*.exe in the target folder. Copy the
            // Night Drive runtime's larp.exe there under a temporary name first so a partial
            // copy is never seen, then rename it into place. It is only ever read as a file
            // name by the installer and is never started from this folder.
            string runner=Path.Combine(home,"larp.exe");
            string runtimeHash=Hash(runtime);
            bool copiedRunner=false;
            if(Directory.Exists(runner))throw new IOException("A folder is in the way of "+runner+". Move it out and retry.");
            if(File.Exists(runner)) {
                if(IsReparse(runner))throw new InvalidDataException("Refusing to use a linked file in the VISE folder: "+runner+".");
                progress("The VISE folder already contains larp.exe; leaving it for the installer's runner detection.");
            } else {
                string temp=runner+".tmp-"+Guid.NewGuid().ToString("N");
                try {
                    File.Copy(runtime,temp,false);
                    if(Hash(temp)!=runtimeHash)throw new IOException("The runner copy for VISE detection did not match "+runtime+".");
                    File.Move(temp,runner);
                } finally {if(File.Exists(temp))try{File.Delete(temp);}catch(IOException){}catch(UnauthorizedAccessException){}}
                copiedRunner=true;
            }

            int exit;
            var tail=new List<string>();
            try {
                progress("Installing VISE from "+bundle.Directory+" into "+home+" …");
                exit=RunInstaller(BuildInstallerPlan(bundle,home),progress,tail);
            } finally {
                bool removed=false;
                if(copiedRunner&&File.Exists(runner)) {
                    // Remove only the copy this call made, and only while it is still the
                    // bytes that were copied, so the VISE folder never keeps a second
                    // larp.exe that could later be mistaken for a runner to start.
                    try {
                        if(Hash(runner)==runtimeHash) {File.Delete(runner);removed=true;}
                        else progress("Kept larp.exe in the VISE folder because it changed during installation.");
                    } catch(IOException) {} catch(UnauthorizedAccessException) {}
                }
                copiedRunner=removed;
            }
            if(exit!=0)
                throw new InvalidOperationException("Installing VISE failed: "+ExplainExit(exit)+" (installer exit code "+exit+")."+(tail.Count>0?" Last installer output: "+string.Join(" | ",tail.Skip(Math.Max(0,tail.Count-6))):""));

            VerifyInstalledHome(home);
            VerifyPreserved(home,preserved);
            var notices=CopyBundleNotices(bundle,home,progress);
            int files=InstalledFileCount(home);
            var result=new InstallResult {
                ViseHome=home,Version=bundle.Version,ExitCode=exit,InstallerChecksummed=bundle.InstallerChecksummed,
                ProxyEnabled=ProxyEnabled(home),InstalledFiles=files,RunnerCopyRemoved=copiedRunner,
                Notices=notices.Copied,NoticesKept=notices.Kept,
                Preserved=preserved.Keys.OrderBy(rel=>rel,StringComparer.Ordinal).ToArray(),Output=string.Join("\n",tail)
            };
            progress("VISE "+bundle.Version+" is installed in "+home+" ("+files+" recorded file(s), proxy "+(result.ProxyEnabled?"enabled":"disabled")+").");
            return result;
        }

        // Install-VISE.cmd does not copy the bundle's licenses/ folder into the target
        // (verified against the official 1.0.1 bundle: the installed folder has none), yet
        // VISE is MIT and its notices belong beside the copies of its binaries - including
        // the ones SynchronizeRuntime puts next to larp.exe. Only entries the bundle's
        // SHA256SUMS.txt covers are copied, each re-hashed from the verified bundle and the
        // written copy; a notice the player changed or replaced is left alone and reported.
        sealed class NoticeCopy {
            internal string[] Copied=new string[0];
            internal string[] Kept=new string[0];
        }

        static NoticeCopy CopyBundleNotices(Bundle bundle,string home,Action<string> progress=null) {
            progress=progress??(_=>{});
            var copied=new List<string>();
            var kept=new List<string>();
            foreach(string rel in bundle.ChecksummedFiles.Where(rel=>rel.StartsWith("licenses/",StringComparison.OrdinalIgnoreCase)).OrderBy(rel=>rel,StringComparer.Ordinal)) {
                string leaf=rel.Substring("licenses/".Length);
                if(!SafeRelative(rel)||leaf.Length==0||rel.EndsWith("/",StringComparison.Ordinal))continue;
                string source=Path.Combine(bundle.Directory,rel.Replace('/','\\'));
                string dest=Path.Combine(home,rel.Replace('/','\\'));
                string want=Hash(source);
                if(Directory.Exists(dest)) {kept.Add(rel);continue;}
                if(File.Exists(dest)) {
                    if(IsReparse(dest)) {kept.Add(rel);continue;}
                    if(Hash(dest)==want) {copied.Add(rel);continue;}
                    kept.Add(rel);
                    progress("Keeping the existing "+rel+" in "+home+": it differs from the official notice and was not overwritten.");
                    continue;
                }
                if(File.Exists(Path.GetDirectoryName(dest)))throw new IOException("A file is in the way of the licenses folder in "+home+": "+Path.GetDirectoryName(dest)+".");
                Directory.CreateDirectory(Path.GetDirectoryName(dest));
                string temp=dest+".vise-notice-"+Guid.NewGuid().ToString("N")+".tmp";
                try {
                    File.Copy(source,temp,false);
                    if(Hash(temp)!=want)throw new IOException("The official notice changed while it was being copied: "+rel+" from "+bundle.Directory+".");
                    File.Move(temp,dest,true);
                    if(Hash(dest)!=want)throw new IOException("The copied notice does not match "+ChecksumListName+": "+rel+" in "+home+".");
                } finally {try {if(File.Exists(temp))File.Delete(temp);} catch(IOException) {} catch(UnauthorizedAccessException) {}}
                copied.Add(rel);
            }
            if(copied.Count>0)progress("Copied "+copied.Count+" official VISE licence notice(s) into "+Path.Combine(home,"licenses")+".");
            return new NoticeCopy {Copied=copied.ToArray(),Kept=kept.ToArray()};
        }

        // The official installer's own record of what it installed (schema
        // vise.installer_manifest.v1, installed_files). Zero when an older installer
        // wrote no list; the check for a usable installation is VerifyInstalledHome.
        static int InstalledFileCount(string home) {
            try {
                using(var document=JsonDocument.Parse(File.ReadAllText(Path.Combine(home,InstallRecordName)))) {
                    JsonElement root=document.RootElement,list;
                    if(root.ValueKind==JsonValueKind.Object&&root.TryGetProperty("installed_files",out list)&&list.ValueKind==JsonValueKind.Array)return list.GetArrayLength();
                }
            } catch(JsonException) {} catch(IOException) {} catch(UnauthorizedAccessException) {}
            return 0;
        }

        internal static Task<InstallResult> InstallViseAsync(string bundleDir,string viseHome,string runtimeExe,Action<string> progress=null,bool allowUncheckedInstaller=false) {
            // No cancellation: stopping an installer mid-write is exactly what its own
            // journal exists to avoid, and it is quick. progress fires on a worker thread.
            return Task.Run(()=>InstallVise(bundleDir,viseHome,runtimeExe,progress,allowUncheckedInstaller));
        }

        // ------------------------------------------------------------------
        // Installed-folder checks and preserved user files
        // ------------------------------------------------------------------

        // Checks that a folder holds a usable VISE installation as the official installer
        // leaves it. Throws with an actionable message otherwise.
        internal static void VerifyInstalledHome(string viseHome) {
            string home=FullDir(viseHome);
            if(!Directory.Exists(home))throw new InvalidOperationException("VISE is not installed: the folder "+home+" does not exist. Install the VISE Runner Bundle from its official release first.");
            if(IsReparse(home))throw new InvalidDataException("Refusing to use a link or junction as the VISE folder: "+home+".");
            string core=Path.Combine(home,CoreName),proxy=Path.Combine(home,ProxyName),off=proxy+".off";
            bool hasProxy=File.Exists(proxy),hasOff=File.Exists(off);
            if(hasProxy&&hasOff)throw new InvalidDataException("Both "+ProxyName+" and "+ProxyName+".off exist in "+home+". Keep one so the VISE on/off state is unambiguous.");
            if(!File.Exists(core))throw new InvalidDataException("VISE core is missing from "+home+" ("+CoreName+"). Reinstall the VISE Runner Bundle with its official installer.");
            if(!hasProxy&&!hasOff)throw new InvalidDataException("VISE proxy is missing from "+home+" ("+ProxyName+"). Reinstall the VISE Runner Bundle with its official installer.");
            string profiles=Path.Combine(home,"profiles");
            if(!Directory.Exists(profiles)||!Directory.EnumerateFiles(profiles,"*.json").Any())
                throw new InvalidDataException("VISE title profiles are missing from "+profiles+". Reinstall the VISE Runner Bundle with its official installer.");
            foreach(string folder in new[] {"plugins","scripts"})
                if(!Directory.Exists(Path.Combine(home,folder)))
                    throw new InvalidDataException("The VISE "+folder+"/ folder is missing from "+home+". Reinstall the VISE Runner Bundle with its official installer.");
            if(!File.Exists(Path.Combine(home,InstallRecordName)))
                throw new InvalidDataException("The VISE installation record is missing from "+home+" ("+InstallRecordName+"). Run the official Install-VISE.cmd into that folder so the installation is complete.");
        }

        // Files the official installer is documented to write or rewrite even though the
        // player owns them, so a change to them is not a lost setting:
        //   * plugins/Kerosene/settings.ini — Update-KeroseneAutoHotkeys sets auto extra
        //     hotkeys to none and update_check=0 (Install-VISE.cmd).
        //   * xinput1_4_orig.dll and xinput1_4.dll.off are payload locations: the installer
        //     copies the proxy into whichever of the two it finds (Resolve-DisabledRel) and
        //     may replace a VISE xinput1_4_orig.dll with the player's custom proxy
        //     (Save-CustomXInputOrig).
        //   * vice.ini is only written when absent; an existing one is preserved
        //     (Invoke-InstallCore iniStatus), so it stays in the snapshot.
        static readonly string[] InstallerManagedOnUpgrade={"plugins/Kerosene/settings.ini","xinput1_4_orig.dll",ProxyName+".off"};

        // Paths the official installer recorded as its own payload (installed_files and
        // file_hashes of .vise-install-manifest.json, and the CLI manifest's files list,
        // as Read-InstallRecord reads them). VISE may move or replace these on an upgrade
        // — for example a previously installed plugins/Kerosene.asi goes to .disabled/ when
        // the next install chooses the default menu — so they are not the player's to
        // protect. Anything else in the folder is.
        static HashSet<string> InstalledRecordFiles(string home) {
            var result=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach(string name in new[] {InstallRecordName,".vise-manage-manifest.json"}) {
                string path=Path.Combine(home,name);
                if(!File.Exists(path)||IsReparse(path))continue;
                try {
                    using(var document=JsonDocument.Parse(File.ReadAllText(path))) {
                        JsonElement root=document.RootElement;
                        if(root.ValueKind!=JsonValueKind.Object)continue;
                        JsonElement list;
                        if(root.TryGetProperty("installed_files",out list)&&list.ValueKind==JsonValueKind.Array)
                            foreach(var item in list.EnumerateArray())
                                if(item.ValueKind==JsonValueKind.String&&SafeRelative(item.GetString().Replace('\\','/')))result.Add(item.GetString().Replace('\\','/'));
                        JsonElement hashMap,cliFiles;
                        if(root.TryGetProperty("file_hashes",out hashMap)&&hashMap.ValueKind==JsonValueKind.Object)
                            foreach(var property in hashMap.EnumerateObject())
                                if(SafeRelative(property.Name.Replace('\\','/')))result.Add(property.Name.Replace('\\','/'));
                        if(root.TryGetProperty("files",out cliFiles)&&cliFiles.ValueKind==JsonValueKind.Array)
                            foreach(var entry in cliFiles.EnumerateArray()) {
                                JsonElement pathField;
                                if(entry.ValueKind==JsonValueKind.Object&&entry.TryGetProperty("path",out pathField)&&pathField.ValueKind==JsonValueKind.String&&SafeRelative(pathField.GetString().Replace('\\','/')))
                                    result.Add(pathField.GetString().Replace('\\','/'));
                            }
                    }
                } catch(JsonException) {} catch(IOException) {} catch(UnauthorizedAccessException) {}
            }
            return result;
        }

        // User-owned files in the VISE folder that an install must not change: the
        // player's settings, plugins, scripts and mods. bundleFiles are the paths the
        // bundle ships, so only files outside that set are the player's.
        internal static SortedDictionary<string,string> SnapshotPreserved(string home,ICollection<string> bundleFiles) {
            string root=FullDir(home);
            var snapshot=new SortedDictionary<string,string>(StringComparer.Ordinal);
            var shipped=new HashSet<string>(bundleFiles??new string[0],StringComparer.OrdinalIgnoreCase);
            foreach(string rel in InstallerManagedOnUpgrade)shipped.Add(rel);
            // VISE-installed payload the installer may legitimately move or replace, except
            // the user files it promises to keep (vise.ini, menu settings, mnk.ini), which
            // stay in the snapshot even though VISE installed them.
            var userKept=new HashSet<string>(new[] {"vise.ini","plugins/vise-menu-settings.json","plugins/vise-mnk.ini"},StringComparer.OrdinalIgnoreCase);
            foreach(string rel in InstalledRecordFiles(root))if(!userKept.Contains(rel))shipped.Add(rel);
            foreach(string name in userKept) {
                string path=Path.Combine(root,name.Replace('/','\\'));
                if(File.Exists(path)&&!IsReparse(path))snapshot[name]=Hash(path);
            }
            // Player-state folders: the standard ones plus any plugins_dir/scripts_dir
            // redirect from vise.ini, so player mods in a custom folder are protected too.
            var folders=new List<string> {"plugins","scripts","mods","packages"};
            foreach(string kind in new[] {"plugin","script"}) {
                string area;
                try {area=ActiveArea(root,kind);} catch(InvalidDataException) {continue;}
                string rel=Path.GetRelativePath(root,area).Replace('\\','/').TrimEnd('/');
                if(rel.Length>0&&rel!="."&&!folders.Contains(rel,StringComparer.OrdinalIgnoreCase))folders.Add(rel);
            }
            foreach(string folder in folders) {
                string area=Path.Combine(root,folder.Replace('/',Path.DirectorySeparatorChar));
                if(!Directory.Exists(area)||IsReparse(area))continue;
                foreach(string file in Directory.EnumerateFiles(area,"*",SearchOption.AllDirectories)) {
                    if(IsReparse(file))continue;
                    string rel=folder+"/"+Path.GetRelativePath(area,file).Replace('\\','/');
                    if(shipped.Contains(rel))continue;
                    string leaf=Path.GetFileName(file);
                    if(leaf.Contains(".pre-vise.bak"))continue;
                    if(!SafeRelative(rel))continue;
                    snapshot[rel]=Hash(file);
                }
            }
            return snapshot;
        }

        internal static void VerifyPreserved(string home,SortedDictionary<string,string> snapshot) {
            string root=FullDir(home);
            var problems=new List<string>();
            foreach(var pair in snapshot) {
                string path=Path.Combine(root,pair.Key.Replace('/','\\'));
                if(!File.Exists(path))problems.Add(pair.Key+" was removed");
                else if(Hash(path)!=pair.Value)problems.Add(pair.Key+" was changed");
            }
            if(problems.Count>0)
                throw new IOException("The VISE installer changed files it should have kept: "+string.Join(", ",problems)+". Check your settings and mods in "+home+" before playing.");
        }

        // ------------------------------------------------------------------
        // Copying VISE into the Night Drive runtime folder
        // ------------------------------------------------------------------

        internal sealed class SyncResult {
            internal string RuntimeDirectory;
            internal string ViseHome;
            internal int Added,Updated,Removed,Unchanged;
            internal List<string> Preserved=new List<string>();
            // Files changed outside the VISE folder that were kept, not overwritten, because
            // the two sides disagree. For a loaded VISE binary, SynchronizeRuntime throws
            // instead (see ThrowCoreConflict); for everything else it is reported here.
            internal List<string> Conflicts=new List<string>();
            internal List<string> Skipped=new List<string>();
            internal string ConflictMessage;
        }

        // The runtime files Windows and the VISE core actually load: the proxy (imported by
        // larp.exe), the core the proxy bootstraps, and ViceHook.dll the core preloads. One
        // of these that differs from the VISE folder copy and that this helper did not copy
        // is someone else's: overwriting it would destroy the player's file, and leaving it
        // would load an unknown proxy or core under the banner of "VISE on". Play fails.
        internal static bool IsLoadedCoreBinary(string rel) {
            foreach(string name in new[] {ProxyName,CoreName,"ViceHook.dll"})
                if(rel.Equals(name,StringComparison.OrdinalIgnoreCase))return true;
            return false;
        }

        // Processes whose image lives in the runtime folder. Windows closes the loader's
        // file handle once an image section exists, so an exclusive file open alone does
        // not prove the game is stopped; the process list does.
        internal static string[] ProcessesIn(string folder) {
            string dir=FullDir(folder);
            var found=new List<string>();
            foreach(Process process in Process.GetProcesses()) {
                try {
                    string image=null;
                    try {image=process.MainModule.FileName;} catch(Exception) {image=null;}
                    if(!string.IsNullOrEmpty(image)&&(SameDir(image,dir)||Inside(image,dir))&&!found.Contains(image,StringComparer.OrdinalIgnoreCase))
                        found.Add(image);
                } catch(Exception) {} finally {process.Dispose();}
            }
            return found.ToArray();
        }

        static bool SameDir(string file,string dir) {
            try {return FullDir(Path.GetDirectoryName(Path.GetFullPath(file))).Equals(dir,StringComparison.OrdinalIgnoreCase);}
            catch(Exception) {return false;}
        }

        // A mapped image refuses a write open: Windows denies write access to a file that
        // backs an image section, and the loader's read/delete share denies a FileShare.None
        // write open as well. Either way the open fails while that image is loaded. Nothing
        // is written; a read-only file is skipped here because its attribute, not a running
        // process, is what a write open would report.
        static bool ImageWriteLocked(string path) {
            if((File.GetAttributes(path)&FileAttributes.ReadOnly)!=0)return false;
            try {using(new FileStream(path,FileMode.Open,FileAccess.ReadWrite,FileShare.None)) {} return false;}
            catch(IOException) {return true;}
            catch(UnauthorizedAccessException) {return true;}
        }

        // True when any process image lives in the runtime folder or an image there refuses
        // a write open. Read-only: safe to call from the UI while deciding whether to Play.
        internal static bool IsRuntimeImageRunning(string runtimeExe) {
            string exe=Path.GetFullPath(runtimeExe);
            if(!File.Exists(exe))return false;
            string dir=FullDir(Path.GetDirectoryName(exe));
            if(ProcessesIn(dir).Length>0)return true;
            foreach(string name in GuardFiles) {
                string path=Path.Combine(dir,name);
                if(File.Exists(path)&&ImageWriteLocked(path))return true;
            }
            return false;
        }

        // Refuses to touch a runtime folder that a running process is using. Three checks,
        // because no single one is enough on Windows: a process scan by image path, an
        // exclusive read open (catches any remaining open handle), and - when the caller is
        // about to write - a write open of each image file (catches a mapped image whose
        // handle the loader has already closed). The folder is also probed for writes.
        static void AssertRuntimeIdle(string runtimeDir,bool forWrite=true) {
            if(IsReparse(runtimeDir))throw new InvalidDataException("Refusing to update a linked Night Drive runtime folder: "+runtimeDir+".");
            string[] running=ProcessesIn(runtimeDir);
            if(running.Length>0)
                throw new IOException("Night Drive is still running from "+runtimeDir+" ("+Path.GetFileName(running[0])+"). Close Night Drive completely and try again.");
            foreach(string name in GuardFiles) {
                string path=Path.Combine(runtimeDir,name);
                if(!File.Exists(path))continue;
                try {using(new FileStream(path,FileMode.Open,FileAccess.Read,FileShare.None)) {}}
                catch(IOException error) {throw new IOException("Night Drive is using "+path+" (the game or another process has it open). Close Night Drive completely and try again.",error);}
                catch(UnauthorizedAccessException error) {throw new IOException("Cannot check "+path+" before updating VISE files: "+error.Message,error);}
                if(!forWrite||(File.GetAttributes(path)&FileAttributes.ReadOnly)!=0)continue;
                try {using(new FileStream(path,FileMode.Open,FileAccess.ReadWrite,FileShare.None)) {}}
                catch(IOException error) {throw new IOException(path+" is loaded by a running process, so Night Drive (or another program using its files) is still open. Close it completely and try again.",error);}
                catch(UnauthorizedAccessException error) {throw new IOException("Cannot open "+path+" for writing to confirm it is not in use: "+error.Message+" Close Night Drive completely; if it is already closed, check the folder's permissions.",error);}
            }
            if(!forWrite)return;
            string probe=Path.Combine(runtimeDir,".vise-sync-probe-"+Guid.NewGuid().ToString("N"));
            try {using(File.Create(probe)) {}}
            catch(Exception error) when(error is IOException||error is UnauthorizedAccessException) {throw new IOException("Cannot write to the Night Drive runtime folder "+runtimeDir+": "+error.Message,error);}
            finally {try {if(File.Exists(probe))File.Delete(probe);} catch(IOException) {} catch(UnauthorizedAccessException) {}}
        }

        // Never copied next to larp.exe: its own executable, replacement shader folders,
        // vendor components (they live in larp-vendor), native mods placed in VISE's VFS
        // mods folder (larp's own loader reads them from the stable mods root instead, and
        // a copy here would load twice), installer leftovers and logs.
        static bool CopyDenied(string rel) {
            string lower=rel.ToLowerInvariant();
            if(lower.EndsWith(".exe"))return true;
            if(lower.StartsWith("shader-replace/"))return true;
            if(lower=="larp-license")return true;
            if(lower.StartsWith("mods/")&&(lower.EndsWith(".dll")||lower.EndsWith(".asi")))return true;
            string first=lower.Contains('/')?lower.Substring(0,lower.IndexOf('/')):lower;
            if(VendorFolders.Contains(first))return true;
            string name=lower.Substring(lower.LastIndexOf('/')+1);
            if(name.StartsWith(".vise-old-")||name.StartsWith(".vise-new-")||name.StartsWith(".vise-sync")||name.Contains(".pre-vise.bak"))return true;
            return false;
        }

        // The VISE folders whose contents follow the binaries into the runtime: the fixed
        // set above plus whatever plugins_dir/scripts_dir redirect in that folder's own
        // vise.ini to. Without the redirect a player's plugins in a custom folder would be
        // silently left behind.
        static string[] AreaPrefixes(string root) {
            var list=new List<string>(FolderAllowed);
            foreach(string kind in new[] {"plugin","script"}) {
                string area=ActiveArea(root,kind);
                string rel=Path.GetRelativePath(root,area).Replace('\\','/').TrimEnd('/');
                if(rel.Length==0||rel==".")throw new InvalidDataException("vise.ini points the VISE "+kind+" folder at the VISE folder itself. Use a plain subfolder name like plugins or scripts.");
                string prefix=rel+"/";
                if(!SafeRelative(rel))throw new InvalidDataException("vise.ini's "+kind+" folder '"+rel+"' is not a path this launcher can copy safely. Use a plain subfolder name.");
                string first=rel.Split('/')[0];
                if(VendorFolders.Contains(first)||ProtectedCustomRoot(first))
                    throw new InvalidDataException("vise.ini's "+kind+" folder '"+rel+"' is inside Night Drive's or VISE's own "+first+" folder. Give the "+kind+" folder its own subfolder (for example plugins) in vise.ini.");
                if(list.Contains(prefix,StringComparer.OrdinalIgnoreCase))continue;
                // Inside a folder already walked (plugins/sub beside plugins/) adds nothing.
                if(list.Any(existing=>prefix.StartsWith(existing,StringComparison.OrdinalIgnoreCase)))continue;
                list.Add(prefix);
            }
            return list.ToArray();
        }

        static SortedDictionary<string,string> CollectSource(string home,ICollection<string> skipped) {
            var map=new SortedDictionary<string,string>(StringComparer.Ordinal);
            foreach(string name in TopLevelAllowed.Where(name=>!string.IsNullOrEmpty(name))) {
                string path=Path.Combine(home,name);
                if(Directory.Exists(path))throw new InvalidDataException("Expected a file but found a folder: "+path+".");
                if(!File.Exists(path))continue;
                if(IsReparse(path))throw new InvalidDataException("Refusing to copy a linked file from the VISE folder: "+path+".");
                map[name]=Hash(path);
            }
            foreach(string prefix in AreaPrefixes(home)) {
                string root=Path.Combine(home,prefix.TrimEnd('/'));
                if(!Directory.Exists(root))continue;
                if(IsReparse(root))throw new InvalidDataException("Refusing to copy through a link in the VISE folder: "+root+".");
                foreach(string entry in Directory.EnumerateFileSystemEntries(root,"*",SearchOption.AllDirectories))
                    if(IsReparse(entry))throw new InvalidDataException("Refusing to copy through a link in the VISE folder: "+entry+".");
                foreach(string file in Directory.EnumerateFiles(root,"*",SearchOption.AllDirectories)) {
                    string rel=prefix+Path.GetRelativePath(root,file).Replace('\\','/');
                    if(!SafeRelative(rel)||CopyDenied(rel)) {skipped.Add(rel);continue;}
                    map[rel]=Hash(file);
                }
            }
            return map;
        }

        static string DestPath(string runtimeDir,string rel) {
            if(!SafeRelative(rel))throw new InvalidDataException("Unsafe VISE file path: "+rel+".");
            string dest=Path.GetFullPath(Path.Combine(runtimeDir,rel.Replace('/','\\')));
            if(!Inside(dest,runtimeDir))throw new InvalidDataException("Refusing to write outside the Night Drive runtime folder: "+rel+".");
            return dest;
        }

        static void EnsurePlainParent(string runtimeDir,string rel) {
            string[] parts=rel.Split('/');
            string current=runtimeDir;
            for(int i=0;i<parts.Length-1;i++) {
                current=Path.Combine(current,parts[i]);
                if(File.Exists(current))throw new InvalidDataException("A file is in the way of the folder for "+rel+" in the Night Drive runtime folder: "+current+".");
                if(Directory.Exists(current)&&IsReparse(current))throw new InvalidDataException("Refusing to copy through a link in the Night Drive runtime folder: "+current+".");
            }
        }

        static void CopyVerified(string home,string rel,string dest,string want) {
            string source=Path.Combine(home,rel.Replace('/','\\'));
            string dir=Path.GetDirectoryName(dest);
            Directory.CreateDirectory(dir);
            string temp=Path.Combine(dir,".vise-sync-"+Guid.NewGuid().ToString("N")+".tmp");
            try {
                File.Copy(source,temp,false);
                if(Hash(temp)!=want)throw new IOException("The VISE file changed while it was being copied: "+rel+" in "+home+".");
                if(File.Exists(dest)&&(File.GetAttributes(dest)&FileAttributes.ReadOnly)!=0)File.SetAttributes(dest,File.GetAttributes(dest)&~FileAttributes.ReadOnly);
                File.Move(temp,dest,true);
            } finally {try {if(File.Exists(temp))File.Delete(temp);} catch(IOException) {} catch(UnauthorizedAccessException) {}}
        }

        static Dictionary<string,string> ReadSyncManifest(string runtimeDir) {
            var map=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            string path=Path.Combine(runtimeDir,SyncManifestName);
            try {
                if(!File.Exists(path)||IsReparse(path))return map;
                string[] lines=File.ReadAllLines(path);
                if(lines.Length==0||lines[0]!=SyncManifestHeader)return map;
                for(int i=1;i<lines.Length;i++) {
                    string line=lines[i];
                    if(line.Length<66||line[64]!=' ')continue;
                    string hash=line.Substring(0,64),rel=line.Substring(65);
                    if(!IsSha256Hex(hash)||!SafeRelative(rel))continue;
                    map[rel]=hash.ToLowerInvariant();
                }
            } catch(IOException) {return map;} catch(UnauthorizedAccessException) {return map;}
            return map;
        }

        static void WriteSyncManifest(string path,SortedDictionary<string,string> files) {
            var text=new StringBuilder(SyncManifestHeader+"\n");
            foreach(var pair in files)text.Append(pair.Value).Append(' ').Append(pair.Key).Append('\n');
            File.WriteAllText(path,text.ToString(),new UTF8Encoding(false));
        }

        static List<string> Rollback(List<Action> undo) {
            var failures=new List<string>();
            for(int i=undo.Count-1;i>=0;i--) {
                try {undo[i]();}
                catch(Exception error) {failures.Add(error.Message);}
            }
            return failures;
        }

        // Mirrors the installed VISE folder into the runtime folder beside larp.exe.
        // Nothing is copied that is not VISE's or the player's own: larp.exe, a shader
        // folder, vendor components, installers and logs stay out. Files that are already
        // identical are left alone.
        //
        // Each file has three versions: the VISE folder's (source), the copy this helper
        // last wrote into the runtime (manifest) and what is on disk there now.
        //   * runtime == source: nothing to do.
        //   * runtime == manifest: the runtime has not been touched since the last copy, so
        //     a change in the VISE folder (a toggle, an upgrade) replaces it.
        //   * runtime == manifest and source changed too: the two sides diverged
        //     independently. CaptureRuntimeChanges is what carries in-game edits back to
        //     the VISE folder; if it has not run, both copies are kept - the runtime copy
        //     is preserved and the VISE folder copy is not written over it - and reported.
        //   * runtime differs from both: someone outside both paths wrote it, so it is kept
        //     and reported rather than overwritten.
        // A VISE core binary (proxy, core, ViceHook) that differs from the VISE folder and
        // was not written by this helper blocks Play: it cannot be overwritten safely and
        // cannot be loaded under "VISE on".
        //
        // Every change is backed up first and restored if any step fails. A failed restore
        // keeps the backup folder so the player can put the files back by hand.
        internal static SyncResult SynchronizeRuntime(string viseHome,string runtimeExe,Action<string> progress=null) {
            progress=progress??(_=>{});
            string home=FullDir(viseHome);
            VerifyInstalledHome(home);
            string exe=Path.GetFullPath(runtimeExe);
            if(!File.Exists(exe))throw new FileNotFoundException("The Night Drive runtime is not installed yet ("+exe+"). Finish the runtime setup before starting the game.",exe);
            if(!Path.GetFileName(exe).Equals("larp.exe",StringComparison.OrdinalIgnoreCase))throw new InvalidOperationException("VISE files are only copied next to larp.exe; got "+exe+".");
            if(IsReparse(exe))throw new InvalidDataException("Refusing to work with a linked runtime executable: "+exe+".");
            string runtimeDir=FullDir(Path.GetDirectoryName(exe));
            if(home.Equals(runtimeDir,StringComparison.OrdinalIgnoreCase)||Inside(home,runtimeDir)||Inside(runtimeDir,home))
                throw new InvalidOperationException("The VISE folder and the Night Drive runtime folder must be separate: "+home+" and "+runtimeDir+".");

            AssertRuntimeIdle(runtimeDir);
            var skipped=new List<string>();
            var source=CollectSource(home,skipped);
            if(!source.ContainsKey(CoreName)||(!source.ContainsKey(ProxyName)&&!source.ContainsKey(ProxyName+".off")))
                throw new InvalidDataException("The VISE folder "+home+" is missing its core or proxy files. Reinstall the VISE Runner Bundle.");

            var previous=ReadSyncManifest(runtimeDir);
            var result=new SyncResult {RuntimeDirectory=runtimeDir,ViseHome=home,Skipped=skipped};
            var manifest=new SortedDictionary<string,string>(StringComparer.Ordinal);
            string manifestPath=Path.Combine(runtimeDir,SyncManifestName);
            string backupDir=Path.Combine(runtimeDir,".vise-sync-backup-"+Guid.NewGuid().ToString("N"));
            var undo=new List<Action>();
            int backupIndex=0;

            // Refuse before writing anything when a loaded VISE binary in the runtime folder is
            // not the one the VISE folder holds and was not written by this helper. That covers
            // a foreign proxy/core sitting where VISE's belongs, and a foreign one present when
            // the VISE folder has none at all. Failing here keeps the runtime folder untouched.
            foreach(string rel in new[] {ProxyName,CoreName,"ViceHook.dll"}.Concat(source.Keys.Where(IsLoadedCoreBinary)).Distinct(StringComparer.OrdinalIgnoreCase)) {
                string dest=DestPath(runtimeDir,rel);
                if(!File.Exists(dest)||IsReparse(dest))continue;
                string have=Hash(dest),want;
                if(source.TryGetValue(rel,out want)&&have==want)continue;
                string recorded;
                bool ours=previous.TryGetValue(rel,out recorded)&&recorded==have;
                if(!ours)ThrowCoreConflict(runtimeDir,rel,dest,home);
            }

            Directory.CreateDirectory(backupDir);
            try {
                byte[] oldManifest=File.Exists(manifestPath)&&!IsReparse(manifestPath)?File.ReadAllBytes(manifestPath):null;
                Func<string,string,string> backup=(rel,file)=> {
                    string copy=Path.Combine(backupDir,(backupIndex++).ToString(System.Globalization.CultureInfo.InvariantCulture)+"-"+Path.GetFileName(rel)+".bak");
                    File.Copy(file,copy,false);
                    return copy;
                };
                foreach(var pair in source) {
                    string rel=pair.Key,want=pair.Value;
                    string dest=DestPath(runtimeDir,rel);
                    EnsurePlainParent(runtimeDir,rel);
                    if(Directory.Exists(dest))throw new InvalidDataException("A folder is in the way of the VISE file "+rel+" in the Night Drive runtime folder. Move that folder out and try again.");
                    if(File.Exists(dest)) {
                        if(IsReparse(dest))throw new InvalidDataException("Refusing to replace a linked file: "+dest+".");
                        string have=Hash(dest);
                        if(have==want) {manifest[rel]=want;result.Unchanged++;continue;}
                        string recorded;
                        bool ours=previous.TryGetValue(rel,out recorded)&&recorded==have;
                        if(!ours) {
                            if(IsLoadedCoreBinary(rel))ThrowCoreConflict(runtimeDir,rel,dest,home);
                            // Three-way check: did the VISE folder's copy move away from what
                            // we last wrote too? If only the runtime side changed, that is the
                            // player's edit and Capture changes owns it; if both moved, the
                            // two versions genuinely disagree.
                            bool homeAlsoChanged=recorded!=null&&recorded!=want;
                            result.Preserved.Add(rel);
                            if(homeAlsoChanged) {
                                result.Conflicts.Add(rel);
                                progress("Both copies of "+rel+" changed since the last sync; keeping the runtime copy in "+dest+" and the VISE folder copy in "+home+". Use Capture changes to bring your edit into the VISE folder, then try again.");
                            } else progress("Keeping "+rel+" in the Night Drive runtime folder: it differs from the VISE folder copy. Use Capture changes to bring your edit into the VISE folder.");
                            continue;
                        }
                        string saved=backup(rel,dest);
                        undo.Add(()=>File.Copy(saved,dest,true));
                        CopyVerified(home,rel,dest,want);
                        result.Updated++;
                        manifest[rel]=want;
                    } else {
                        undo.Add(()=> {if(File.Exists(dest))File.Delete(dest);});
                        CopyVerified(home,rel,dest,want);
                        result.Added++;
                        manifest[rel]=want;
                    }
                }
                foreach(var pair in previous) {
                    if(source.ContainsKey(pair.Key))continue;
                    string dest=DestPath(runtimeDir,pair.Key);
                    if(!File.Exists(dest))continue;
                    if(IsReparse(dest)||Hash(dest)!=pair.Value) {result.Preserved.Add(pair.Key);continue;}
                    if((File.GetAttributes(dest)&FileAttributes.ReadOnly)!=0)File.SetAttributes(dest,File.GetAttributes(dest)&~FileAttributes.ReadOnly);
                    string saved=backup(pair.Key,dest);
                    undo.Add(()=>File.Copy(saved,dest,true));
                    File.Delete(dest);
                    result.Removed++;
                }
                undo.Add(()=> {
                    if(oldManifest==null) {if(File.Exists(manifestPath))File.Delete(manifestPath);}
                    else File.WriteAllBytes(manifestPath,oldManifest);
                });
                WriteSyncManifest(manifestPath,manifest);
            } catch(Exception error) {
                throw SyncFailure(error,undo,backupDir);
            }
            // Only a restored-or-never-needed copy gets here: a failed restore returns above
            // and deliberately leaves the backups in place.
            TryDeleteDir(backupDir);
            progress("VISE files in the runtime: "+result.Added+" added, "+result.Updated+" updated, "+result.Removed+" removed, "+result.Unchanged+" unchanged"+(result.Preserved.Count>0?", "+result.Preserved.Count+" kept as yours":"")+".");
            if(result.Conflicts.Count>0)result.ConflictMessage=ConflictMessage(result);
            return result;
        }

        static void ThrowCoreConflict(string runtimeDir,string rel,string dest,string home) {
            throw new IOException("The Night Drive runtime folder has its own "+rel+" ("+dest+") that is not the copy in "+home+" and was not written by this launcher. VISE is not loading the verified "+rel+" from the VISE folder and is not overwriting the file that is there, so Night Drive will not start the game with VISE enabled. Move or rename that file out of "+runtimeDir+", or reinstall VISE, then try again.");
        }

        // Runs the undo list for a failed sync. When every step was restored the backup folder
        // is no longer needed; when any restore failed the folder is kept, because it holds the
        // only remaining copy of what the failed run replaced.
        static IOException SyncFailure(Exception error,List<Action> undo,string backupDir) {
            var failures=Rollback(undo);
            if(failures.Count==0)TryDeleteDir(backupDir);
            return new IOException("Copying VISE into the Night Drive runtime folder failed: "+error.Message
                +(failures.Count==0?" The previous runtime files were restored."
                    :" Some files could not be restored: "+string.Join("; ",failures)+". Backups of everything this run replaced are kept in "+backupDir+" so you can put them back by hand."),error);
        }

        static string ConflictMessage(SyncResult result) {
            return "Some VISE files in the Night Drive runtime folder were changed outside the VISE folder: "+string.Join(", ",result.Conflicts)+". "
                +"Nothing of yours was overwritten. Use Capture changes to bring your in-game edits into the VISE folder, or move the listed file(s) out of "+result.RuntimeDirectory+".";
        }

        static void TryDeleteDir(string dir) {
            try {if(Directory.Exists(dir))Directory.Delete(dir,true);}
            catch(IOException) {} catch(UnauthorizedAccessException) {}
        }

        internal static Task<SyncResult> SynchronizeRuntimeAsync(string viseHome,string runtimeExe,Action<string> progress=null) {
            return Task.Run(()=>SynchronizeRuntime(viseHome,runtimeExe,progress));
        }

        // True when the runtime folder already carries exactly what a sync would produce
        // (a file the player edited in the runtime folder counts as settled, since a sync
        // would preserve it again). Reads only, so it is safe while the game runs.
        internal static bool IsSynchronized(string viseHome,string runtimeExe) {
            string home=FullDir(viseHome);
            if(!IsInstalled(home))return false;
            string exe=Path.GetFullPath(runtimeExe);
            if(!File.Exists(exe))return false;
            string runtimeDir=FullDir(Path.GetDirectoryName(exe));
            var skipped=new List<string>();
            SortedDictionary<string,string> source;
            // A protected/unusable plugins_dir or scripts_dir in vise.ini is not something
            // IsSynchronized can report as settled; let the sync raise the explanation.
            try {source=CollectSource(home,skipped);} catch(IOException) {return false;} catch(UnauthorizedAccessException) {return false;} catch(InvalidDataException) {return false;} catch(InvalidOperationException) {return false;}
            var previous=ReadSyncManifest(runtimeDir);
            foreach(var pair in source) {
                string dest=DestPath(runtimeDir,pair.Key);
                if(!File.Exists(dest))return false;
                string have=Hash(dest);
                if(have==pair.Value)continue;
                string recorded;
                bool ours=previous.TryGetValue(pair.Key,out recorded)&&recorded==have;
                if(ours)return false;
                // A loaded VISE binary that is not ours is never "settled": Play must fail.
                if(IsLoadedCoreBinary(pair.Key))return false;
            }
            foreach(var pair in previous) {
                if(source.ContainsKey(pair.Key))continue;
                string dest=DestPath(runtimeDir,pair.Key);
                if(File.Exists(dest)&&Hash(dest)==pair.Value)return false;
            }
            return true;
        }

        // The call for Play: copies only when the runtime folder is out of date. Returns
        // null when it already matched. Throws, rather than returning, when a VISE binary in
        // the runtime folder is not the verified one - Play must fail instead of loading an
        // unknown proxy or core. A non-binary file the player changed is kept and reported.
        internal static SyncResult EnsureSynchronized(string viseHome,string runtimeExe,Action<string> progress=null) {
            if(!IsInstalled(viseHome))return null;
            if(IsSynchronized(viseHome,runtimeExe))return null;
            return SynchronizeRuntime(viseHome,runtimeExe,progress);
        }

        // ------------------------------------------------------------------
        // VISE plugins and Luau scripts: official enable/disable state
        // ------------------------------------------------------------------
        //
        // VISE's own tools disable a plugin or script by MOVING it into a `.disabled/`
        // subfolder of the active folder; they never rename it with a suffix:
        //   * scripts/vise-manage.py `_toggle_item` (plugins: .asi/.so, scripts: .luau) moves
        //     <dir>/<name> <-> <dir>/.disabled/<name>, and `_scan_plugins` / `_scan_scripts`
        //     list both folders as the two states.
        //   * the in-game menu does the same move (plugins/vise-menu/src/luau_script_manager.hpp
        //     enable_script/disable_script, rename into `.disabled`).
        //   * the loader scans only flat files with the exact extension
        //     (core/src/offline_plugin_manager.cpp scan(): `.asi`; plugins/luau/src/
        //     directory_watch.cpp: `.luau`), so both `.disabled/<name>` and a stray
        //     `<name>.asi.off` are ignored at load time.
        // `.off` is therefore accepted as a legacy/foreign "disabled" marker (an earlier
        // launcher build renamed files that way) but is never written: toggling always uses
        // the official `.disabled/` location.
        //
        // The folders come from vise.ini's plugins_dir/scripts_dir when set (core_config.cpp
        // validates them with is_safe_relative_subdir and defaults to plugins/scripts), so
        // a custom layout is followed rather than guessed.

        internal sealed class ViseItems {
            internal string Kind;
            internal string ActiveDirectory;
            internal string DisabledDirectory;
            internal string[] Enabled=new string[0];
            internal string[] Disabled=new string[0];
            // Present in both states, or both disabled forms at once: listed, never toggled.
            internal string[] Conflicts=new string[0];
            // Links, junctions or names this helper will not touch.
            internal string[] Unsafe=new string[0];
        }

        internal static ViseItems EnumeratePlugins(string viseHome) {
            return EnumerateViseItems(viseHome,"plugin",".asi");
        }

        internal static ViseItems EnumerateScripts(string viseHome) {
            return EnumerateViseItems(viseHome,"script",".luau");
        }

        internal static bool SetPluginEnabled(string viseHome,string name,bool enabled) {
            return SetViseItemEnabled(viseHome,"plugin",".asi",name,enabled);
        }

        internal static bool SetScriptEnabled(string viseHome,string name,bool enabled) {
            return SetViseItemEnabled(viseHome,"script",".luau",name,enabled);
        }

        // Flips one plugin/script and returns its new enabled state.
        internal static bool TogglePlugin(string viseHome,string name) {
            var view=EnumeratePlugins(viseHome);
            if(view.Conflicts.Contains(name,StringComparer.OrdinalIgnoreCase))
                throw new InvalidOperationException("The VISE plugin "+name+" exists in both enabled and disabled form. Keep one copy before toggling.");
            return SetPluginEnabled(viseHome,name,!view.Enabled.Contains(name,StringComparer.OrdinalIgnoreCase));
        }

        internal static bool ToggleScript(string viseHome,string name) {
            var view=EnumerateScripts(viseHome);
            if(view.Conflicts.Contains(name,StringComparer.OrdinalIgnoreCase))
                throw new InvalidOperationException("The VISE script "+name+" exists in both enabled and disabled form. Keep one copy before toggling.");
            return SetScriptEnabled(viseHome,name,!view.Enabled.Contains(name,StringComparer.OrdinalIgnoreCase));
        }

        static string ActiveArea(string home,string kind) {
            string key=kind=="script"?"scripts_dir":"plugins_dir";
            string fallback=kind=="script"?"scripts":"plugins";
            string subdir=ConfiguredSubdir(home,key,fallback);
            string area=Path.GetFullPath(Path.Combine(home,subdir.Replace('/',Path.DirectorySeparatorChar)));
            if(!Inside(area,home))throw new InvalidDataException("vise.ini's "+key+" points outside the VISE folder: "+subdir+".");
            return area;
        }

        // Reads plugins_dir / scripts_dir from [vise] in vise.ini, with the same comment rule
        // as core/src/core_config.cpp strip_config_comment and its is_safe_relative_subdir
        // acceptance. A value the core would accept but this helper cannot join safely stops
        // with an explanation instead of silently managing the default folder.
        static string ConfiguredSubdir(string home,string key,string fallback) {
            string ini=Path.Combine(home,"vise.ini");
            if(!File.Exists(ini)||IsReparse(ini))return fallback;
            string section="vise",value=null;
            foreach(string raw in File.ReadLines(ini)) {
                string line=StripIniComment(raw).Trim();
                if(line.Length==0)continue;
                if(line[0]=='[') {
                    if(line.Length<2||line[line.Length-1]!=']')continue;
                    section=line.Substring(1,line.Length-2).Trim().ToLowerInvariant();
                    continue;
                }
                if(section!="vise")continue;
                int eq=line.IndexOf('=');
                if(eq<=0)continue;
                if(line.Substring(0,eq).Trim().ToLowerInvariant()!=key)continue;
                value=line.Substring(eq+1).Trim();
            }
            if(string.IsNullOrEmpty(value)||value==fallback)return fallback;
            foreach(char c in value)if(c<0x20||c==0x7f||c==':')throw new InvalidDataException("vise.ini sets "+key+" to a value this launcher will not use: "+value+".");
            if(value[0]=='/'||value[0]=='\\'||value.Contains(".."))throw new InvalidDataException("vise.ini sets "+key+" outside the VISE folder: "+value+". Change it to a plain subfolder name or remove the line.");
            string normal=value.Replace('\\','/');
            if(!SafeRelative(normal))throw new InvalidDataException("vise.ini sets "+key+" to '"+value+"', which this launcher cannot manage safely. Change it to a plain subfolder name (for example "+fallback+") in "+ini+".");
            return normal.TrimEnd('/');
        }

        static string StripIniComment(string line) {
            int comment=line.IndexOfAny(new[] {'#',';'});
            int eq=line.IndexOf('=');
            if(comment>=0&&eq>=0&&eq<comment) {
                int open=eq+1;
                while(open<line.Length&&(line[open]==' '||line[open]=='\t'||line[open]=='\r'))open++;
                if(open<line.Length&&line[open]=='"')
                    for(int close=line.IndexOf('"',open+1);close>=0;close=line.IndexOf('"',close+1)) {
                        int next=close+1;
                        while(next<line.Length&&(line[next]==' '||line[next]=='\t'||line[next]=='\r'))next++;
                        if(next>=line.Length||line[next]=='#'||line[next]==';')return line.Substring(0,close+1);
                    }
            }
            return comment>=0?line.Substring(0,comment):line;
        }

        static bool SafeItemName(string name,string extension) {
            if(string.IsNullOrEmpty(name)||name.Length>200)return false;
            if(!name.EndsWith(extension,StringComparison.OrdinalIgnoreCase))return false;
            if(name.IndexOfAny(new[] {'/','\\',':'})>=0)return false;
            if(name.IndexOfAny(Path.GetInvalidFileNameChars())>=0)return false;
            if(name.EndsWith(" ",StringComparison.Ordinal)||name.EndsWith(".",StringComparison.Ordinal))return false;
            return SafeNameStem(name);
        }

        static ViseItems EnumerateViseItems(string viseHome,string kind,string extension) {
            string home=FullDir(viseHome);
            var view=new ViseItems {Kind=kind};
            if(IsReparse(home))throw new InvalidOperationException("The VISE folder cannot be a link or junction: "+home);
            view.ActiveDirectory=ActiveArea(home,kind);
            view.DisabledDirectory=Path.Combine(view.ActiveDirectory,".disabled");
            if(!Directory.Exists(view.ActiveDirectory))return view;
            if(IsReparse(view.ActiveDirectory))throw new InvalidOperationException("The VISE "+kind+" folder cannot be a link or junction: "+view.ActiveDirectory);

            var enabled=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var disabled=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var unsafeNames=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach(string entry in Directory.EnumerateFiles(view.ActiveDirectory)) {
                string name=Path.GetFileName(entry);
                if(name.EndsWith(".bak",StringComparison.OrdinalIgnoreCase))continue;
                if(name.EndsWith(extension+DisabledSuffix,StringComparison.OrdinalIgnoreCase)) {
                    string logical=name.Substring(0,name.Length-DisabledSuffix.Length);
                    if(!SafeItemName(logical,extension))continue;
                    if(IsReparse(entry)) {unsafeNames.Add(logical);continue;}
                    disabled.Add(logical);
                } else if(name.EndsWith(extension,StringComparison.OrdinalIgnoreCase)) {
                    if(!SafeItemName(name,extension)) {unsafeNames.Add(name);continue;}
                    if(IsReparse(entry)) {unsafeNames.Add(name);continue;}
                    enabled.Add(name);
                }
            }
            if(Directory.Exists(view.DisabledDirectory)) {
                if(IsReparse(view.DisabledDirectory))throw new InvalidOperationException("VISE's "+kind+" disabled folder cannot be a link or junction: "+view.DisabledDirectory);
                foreach(string entry in Directory.EnumerateFiles(view.DisabledDirectory)) {
                    string name=Path.GetFileName(entry);
                    if(!name.EndsWith(extension,StringComparison.OrdinalIgnoreCase))continue;
                    if(!SafeItemName(name,extension)) {unsafeNames.Add(name);continue;}
                    if(IsReparse(entry)) {unsafeNames.Add(name);continue;}
                    disabled.Add(name);
                }
            } else if(File.Exists(view.DisabledDirectory))
                throw new IOException("A file is where VISE's "+kind+" disabled folder belongs: "+view.DisabledDirectory+". Rename it so disabled "+kind+"s can be kept there.");

            var conflicts=new List<string>();
            var on=new List<string>();
            var off=new List<string>();
            foreach(string name in enabled) {if(disabled.Contains(name))conflicts.Add(name);else on.Add(name);}
            foreach(string name in disabled)if(!enabled.Contains(name))off.Add(name);
            on.Sort(StringComparer.OrdinalIgnoreCase);off.Sort(StringComparer.OrdinalIgnoreCase);
            conflicts.Sort(StringComparer.OrdinalIgnoreCase);
            view.Enabled=on.ToArray();view.Disabled=off.ToArray();view.Conflicts=conflicts.ToArray();
            view.Unsafe=unsafeNames.OrderBy(name=>name,StringComparer.OrdinalIgnoreCase).ToArray();
            return view;
        }

        // Enables or disables one plugin/script using VISE's official move semantics:
        // <active>/<name> <-> <active>/.disabled/<name>. A legacy <name><ext>.off in the
        // active folder is accepted as "disabled" and renamed back to <name> when enabled.
        // Returns true when a file was moved.
        internal static bool SetViseItemEnabled(string viseHome,string kind,string extension,string name,bool enabled) {
            string home=FullDir(viseHome);
            if(string.IsNullOrWhiteSpace(name))throw new ArgumentException("A "+kind+" file name is required (for example MyMod"+extension+").","name");
            string trimmed=name.Trim();
            if(!SafeItemName(trimmed,extension))
                throw new ArgumentException("Expected a plain VISE "+kind+" file name ending in "+extension+" (for example MyMod"+extension+"), got: "+name,name);
            if(IsReparse(home))throw new InvalidOperationException("The VISE folder cannot be a link or junction: "+home);
            string activeDir=ActiveArea(home,kind);
            string disabledDir=Path.Combine(activeDir,".disabled");
            string active=Path.Combine(activeDir,trimmed),disabled=Path.Combine(disabledDir,trimmed),legacyOff=active+DisabledSuffix;
            bool hasActive=File.Exists(active),hasDisabled=File.Exists(disabled),hasOff=File.Exists(legacyOff);
            if(hasActive&&(hasDisabled||hasOff))
                throw new InvalidOperationException("VISE's "+kind+" '"+trimmed+"' exists in both enabled and disabled form ("+active+" and "+(hasDisabled?disabled:legacyOff)+"). Keep one copy before toggling.");
            if(hasDisabled&&hasOff)
                throw new InvalidOperationException("VISE's "+kind+" '"+trimmed+"' has two disabled copies: "+disabled+" and "+legacyOff+". Keep one before toggling.");
            foreach(string path in new[] {active,disabled,legacyOff}) {
                if(Directory.Exists(path))throw new IOException("Expected a file but found a folder: "+path);
                if(File.Exists(path)&&IsReparse(path))throw new IOException("Refusing to rename a linked VISE "+kind+": "+path);
            }
            if(enabled) {
                if(hasActive)return false;
                if(!hasDisabled&&!hasOff)throw new FileNotFoundException("No VISE "+kind+" named "+trimmed+" is enabled or disabled in "+activeDir,disabled);
                if(Directory.Exists(activeDir)&&IsReparse(activeDir))throw new InvalidOperationException("The VISE "+kind+" folder cannot be a link or junction: "+activeDir);
                Directory.CreateDirectory(activeDir);
                File.Move(hasDisabled?disabled:legacyOff,active);
                return true;
            }
            if(hasDisabled||hasOff)return false;
            if(!hasActive)throw new FileNotFoundException("No VISE "+kind+" named "+trimmed+" is enabled in "+activeDir,active);
            if(File.Exists(disabledDir))throw new IOException("A file is where VISE's "+kind+" disabled folder belongs: "+disabledDir+".");
            Directory.CreateDirectory(disabledDir);
            if(IsReparse(disabledDir))throw new InvalidOperationException("VISE's "+kind+" disabled folder cannot be a link or junction: "+disabledDir);
            File.Move(active,disabled);
            return true;
        }

        // ------------------------------------------------------------------
        // Capturing in-game changes back into the stable VISE folder
        // ------------------------------------------------------------------
        //
        // Play copies the VISE folder into a per-build runtime folder; the player then edits
        // vise.ini or the in-game menu settings, adds scripts, or toggles a plugin there.
        // The next larp update points Play at a brand-new runtime folder built from the VISE
        // folder alone, so those edits are lost unless they are carried back first. This is
        // what CaptureRuntimeChanges does, and why the launcher calls it after Play and
        // before installing or switching runtimes.
        //
        // The sync manifest written by SynchronizeRuntime is the common ancestor (what was
        // written into the runtime). For every user-state file three hashes are compared -
        // ancestor, VISE folder, runtime - so a one-sided edit is carried over, while two
        // sides that moved independently are both preserved: the home and runtime copies are
        // copied into a dated backup folder inside the VISE folder, neither is overwritten,
        // and the conflict is reported for the player to settle.
        //
        // Only user state is captured: vise.ini and the plugins/, scripts/, mods/, packages/
        // and profiles/ folders. The proxy, core and ViceHook are never copied back.

        internal sealed class CaptureResult {
            internal string RuntimeDirectory;
            internal string ViseHome;
            internal List<string> Captured=new List<string>();   // runtime edit copied into the VISE folder
            internal List<string> Added=new List<string>();      // new file created in the runtime, copied back
            internal List<string> Removed=new List<string>();    // removed in the runtime, removed from the VISE folder
            internal List<string> Conflicts=new List<string>();  // edited on both sides; both copies preserved
            internal string BackupDirectory;
            internal string ConflictMessage;
            internal int Unchanged;
        }

        // User state: vise.ini plus the folders the sync copies out of the VISE folder that
        // players can change in game (plugins/, scripts/, their vise.ini redirects, VISE
        // mods overrides and packages). Never the proxy, core or the shipped licence notices.
        static readonly string[] CaptureRoots={"mods/","packages/","profiles/"};

        static bool CaptureArea(string rel,IEnumerable<string> prefixes) {
            if(rel.Equals("vise.ini",StringComparison.OrdinalIgnoreCase))return true;
            if(rel.StartsWith("licenses/",StringComparison.OrdinalIgnoreCase))return false;
            foreach(string prefix in prefixes.Concat(CaptureRoots))
                if(rel.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))return true;
            return false;
        }

        // Carries in-game runtime changes back into the stable VISE folder. Call after Play
        // finishes and before installing VISE or switching to a new runtime. The runtime
        // must not be running; nothing in the runtime folder is modified or deleted.
        internal static CaptureResult CaptureRuntimeChanges(string viseHome,string runtimeExe,Action<string> progress=null) {
            progress=progress??(_=>{});
            string home=FullDir(viseHome);
            VerifyInstalledHome(home);
            string exe=Path.GetFullPath(runtimeExe);
            if(!File.Exists(exe))throw new FileNotFoundException("The Night Drive runtime was not found ("+exe+").",exe);
            string runtimeDir=FullDir(Path.GetDirectoryName(exe));
            if(home.Equals(runtimeDir,StringComparison.OrdinalIgnoreCase)||Inside(home,runtimeDir)||Inside(runtimeDir,home))
                throw new InvalidOperationException("The VISE folder and the Night Drive runtime folder must be separate: "+home+" and "+runtimeDir+".");
            AssertRuntimeIdle(runtimeDir,false);

            var result=new CaptureResult {RuntimeDirectory=runtimeDir,ViseHome=home};
            var ancestor=ReadSyncManifest(runtimeDir);
            var homeFiles=new SortedDictionary<string,string>(StringComparer.Ordinal);
            var runtimeFiles=new SortedDictionary<string,string>(StringComparer.Ordinal);
            var skipped=new List<string>();
            // Both sides' vise.ini may redirect plugins_dir/scripts_dir (the player can
            // change it in game), so the folders to look at are the union of what each
            // side's configuration names beside the standard set.
            var prefixes=new List<string>(AreaPrefixes(home));
            foreach(string prefix in AreaPrefixes(runtimeDir))
                if(!prefixes.Contains(prefix,StringComparer.OrdinalIgnoreCase))prefixes.Add(prefix);
            foreach(var pair in CollectSource(home,skipped))
                if(CaptureArea(pair.Key,prefixes))homeFiles[pair.Key]=pair.Value;
            if(Directory.Exists(runtimeDir)) {
                if(IsReparse(runtimeDir))throw new InvalidDataException("Refusing to read a linked runtime folder: "+runtimeDir+".");
                foreach(string prefix in prefixes) {
                    string root=Path.Combine(runtimeDir,prefix.TrimEnd('/'));
                    if(!Directory.Exists(root))continue;
                    if(IsReparse(root))throw new InvalidDataException("Refusing to capture through a link in the runtime folder: "+root+".");
                    foreach(string entry in Directory.EnumerateFileSystemEntries(root,"*",SearchOption.AllDirectories))
                        if(IsReparse(entry))throw new InvalidDataException("Refusing to capture through a link in the runtime folder: "+entry+".");
                    foreach(string file in Directory.EnumerateFiles(root,"*",SearchOption.AllDirectories)) {
                        string rel=prefix+Path.GetRelativePath(root,file).Replace('\\','/');
                        if(!SafeRelative(rel)||CopyDenied(rel))continue;
                        runtimeFiles[rel]=Hash(file);
                    }
                }
                string ini=Path.Combine(runtimeDir,"vise.ini");
                if(File.Exists(ini)&&!IsReparse(ini))runtimeFiles["vise.ini"]=Hash(ini);
            }

            var names=new SortedSet<string>(StringComparer.Ordinal);
            foreach(string rel in ancestor.Keys)if(CaptureArea(rel,prefixes))names.Add(rel);
            foreach(string rel in homeFiles.Keys)names.Add(rel);
            foreach(string rel in runtimeFiles.Keys)names.Add(rel);

            var backups=new List<KeyValuePair<string,string>>(); // rel -> backup copy to make (source path, dest rel)
            Action<string,string,string> planBackup=(side,rel,source)=> {
                if(string.IsNullOrEmpty(result.BackupDirectory)) {
                    result.BackupDirectory=Path.Combine(home,".vise-capture-backup-"+DateTime.Now.ToString("yyyyMMdd-HHmmss"));
                    Directory.CreateDirectory(result.BackupDirectory);
                }
                string dest=Path.Combine(result.BackupDirectory,(side+"-"+rel).Replace('/','\\'));
                Directory.CreateDirectory(Path.GetDirectoryName(dest));
                File.Copy(source,dest,true);
            };

            foreach(string rel in names) {
                string homePath=Path.Combine(home,rel.Replace('/','\\')),runtimePath=Path.Combine(runtimeDir,rel.Replace('/','\\'));
                string homeHash,runtimeHash,baseHash;
                bool hasHome=homeFiles.TryGetValue(rel,out homeHash),hasRuntime=runtimeFiles.TryGetValue(rel,out runtimeHash);
                ancestor.TryGetValue(rel,out baseHash);

                if(hasRuntime&&hasHome) {
                    if(runtimeHash==homeHash) {result.Unchanged++;continue;}
                    if(baseHash!=null&&runtimeHash==baseHash)continue;          // runtime untouched; the VISE folder's own edit wins
                    if(baseHash!=null&&homeHash==baseHash) {                    // only the runtime side moved: carry it back
                        Directory.CreateDirectory(Path.GetDirectoryName(homePath));
                        CopyVerified(runtimeDir,rel,homePath,runtimeHash);
                        result.Captured.Add(rel);
                        progress("Captured "+rel+" from the runtime folder into the VISE folder.");
                        continue;
                    }
                    // Both sides moved (or the file existed on both sides before any sync).
                    planBackup("home",rel,homePath);
                    planBackup("runtime",rel,runtimePath);
                    result.Conflicts.Add(rel);
                    continue;
                }
                if(hasRuntime&&!hasHome) {
                    if(baseHash==null) {                                        // added in the runtime
                        Directory.CreateDirectory(Path.GetDirectoryName(homePath));
                        CopyVerified(runtimeDir,rel,homePath,runtimeHash);
                        result.Added.Add(rel);
                        progress("Captured new "+rel+" from the runtime folder into the VISE folder.");
                        continue;
                    }
                    if(runtimeHash==baseHash)continue;                          // removed in the VISE folder; the VISE folder wins
                    planBackup("runtime",rel,runtimePath);                      // removed on one side, edited on the other
                    result.Conflicts.Add(rel);
                    continue;
                }
                if(!hasRuntime&&hasHome) {
                    if(baseHash!=null&&homeHash==baseHash) {                    // moved or removed in the runtime (a toggle does this)
                        if((File.GetAttributes(homePath)&FileAttributes.ReadOnly)!=0)File.SetAttributes(homePath,File.GetAttributes(homePath)&~FileAttributes.ReadOnly);
                        File.Delete(homePath);
                        result.Removed.Add(rel);
                        progress("Removed "+rel+" from the VISE folder: it is gone from the runtime folder.");
                        continue;
                    }
                    if(baseHash!=null&&homeHash!=baseHash) {                    // edited in the VISE folder, removed in the runtime
                        planBackup("home",rel,homePath);
                        result.Conflicts.Add(rel);
                        continue;
                    }
                    continue;                                                   // never synced: the VISE folder's own file, left alone
                }
            }

            if(result.Conflicts.Count>0) {
                result.ConflictMessage="The VISE folder and the runtime folder both changed: "+string.Join(", ",result.Conflicts)+". "
                    +"Neither copy was overwritten. Both versions are saved in "+(result.BackupDirectory??"(backup failed)")+" (home-* is the VISE folder's, runtime-* the runtime's). "
                    +"Put the version you want in "+home+" and delete the other before installing VISE or switching runtimes.";
                progress(result.ConflictMessage);
            }
            progress("VISE capture: "+result.Captured.Count+" changed, "+result.Added.Count+" added, "+result.Removed.Count+" removed, "+result.Unchanged+" unchanged"+(result.Conflicts.Count>0?", "+result.Conflicts.Count+" conflict(s) preserved":"")+".");
            return result;
        }

        // ------------------------------------------------------------------
        // Self-test: isolated temp folders, real files and hashes, no installer run,
        // no network, no live launcher or game state touched.
        // ------------------------------------------------------------------

        internal static void SelfTest() {
            string scratch=Path.Combine(Path.GetTempPath(),"nd-vise-test-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(scratch);
            try {
                ModsChecks(scratch);
                PathChecks();
                BundleChecks(scratch);
                HomeChecks(scratch);
                PreservedChecks(scratch);
                SyncChecks(scratch);
                GuardChecks(scratch);
                LoopbackChecks(scratch);
                EnvChecks();
                ItemsChecks(scratch);
                CaptureChecks(scratch);
                CoreConflictChecks(scratch);
                RollbackRetentionChecks(scratch);
                CustomAreaChecks(scratch);
                NoticeChecks(scratch);
            } finally {DeleteTree(scratch);}
        }

        static void Check(bool condition,string what) {
            if(!condition)throw new Exception("VISE helper self-test failed: "+what+".");
        }

        static void Expect<T>(Action action,string what) where T:Exception {
            try {action();}
            catch(T) {return;}
            catch(Exception error) {throw new Exception("VISE helper self-test failed: "+what+" threw "+error.GetType().Name+" instead of "+typeof(T).Name+": "+error.Message);}
            throw new Exception("VISE helper self-test failed: "+what+" did not throw.");
        }

        static void DeleteTree(string dir) {
            try {
                if(!Directory.Exists(dir))return;
                foreach(string entry in Directory.EnumerateFileSystemEntries(dir,"*",SearchOption.AllDirectories).ToArray())
                    if((File.GetAttributes(entry)&FileAttributes.ReparsePoint)!=0)
                        try {if(Directory.Exists(entry))Directory.Delete(entry);else File.Delete(entry);} catch(IOException) {} catch(UnauthorizedAccessException) {}
                Directory.Delete(dir,true);
            } catch(IOException) {} catch(UnauthorizedAccessException) {}
        }

        static void Put(string root,string rel,string text) {
            string path=Path.Combine(root,rel.Replace('/','\\'));
            Directory.CreateDirectory(Path.GetDirectoryName(path));
            File.WriteAllText(path,text,new UTF8Encoding(false));
        }

        // --- native mods ---

        static void ModsChecks(string scratch) {
            string root=Path.Combine(scratch,"mods-native");
            Directory.CreateDirectory(root);
            Put(root,"Alpha.asi","alpha");
            Put(root,"Beta.dll.off","beta");
            Put(root,"Gamma.dll","gamma");
            Put(root,"Dup.asi","one");
            Put(root,"Dup.asi.off","two");
            Put(root,"unrelated.txt","text");
            Put(root,"Notes.asi.off.bak","not a mod");

            var view=LarpMods.Enumerate(root);
            Check(view.Enabled.Contains("Alpha.asi")&&view.Enabled.Contains("Gamma.dll"),"enabled mods should be listed");
            Check(view.Disabled.Contains("Beta.dll"),"a .off mod should be listed as disabled");
            Check(view.Conflicts.Contains("Dup.asi"),"a name present in both states should be a conflict");
            Check(!view.Enabled.Contains("Dup.asi")&&!view.Disabled.Contains("Dup.asi"),"a conflict should not appear in either state");
            Check(view.Enabled.Length==2&&view.Disabled.Length==1,"unrelated files should be ignored");

            Check(LarpMods.Toggle(root,"Alpha.asi")==false,"toggling an enabled mod should disable it");
            Check(File.Exists(Path.Combine(root,"Alpha.asi.off"))&&!File.Exists(Path.Combine(root,"Alpha.asi")),"disable should rename to .off");
            Check(LarpMods.Toggle(root,"Alpha.asi")==true,"toggling a disabled mod should enable it");
            Check(File.Exists(Path.Combine(root,"Alpha.asi"))&&!File.Exists(Path.Combine(root,"Alpha.asi.off")),"enable should rename back");
            Check(LarpMods.SetEnabled(root,"Alpha.asi",true)==false,"enabling an enabled mod should report no change");

            Expect<InvalidOperationException>(()=>LarpMods.Toggle(root,"Dup.asi"),"toggling a conflicting mod");
            Expect<ArgumentException>(()=>LarpMods.SetEnabled(root,"../Alpha.asi",false),"a traversal name");
            Expect<ArgumentException>(()=>LarpMods.SetEnabled(root,"Alpha.txt",false),"a non-mod extension");
            Expect<ArgumentException>(()=>LarpMods.SetEnabled(root,"Alpha.asi.off",false),"a .off name instead of the mod name");
            Expect<ArgumentException>(()=>LarpMods.SetEnabled(root,"con.asi",false),"a reserved device name");
            Expect<FileNotFoundException>(()=>LarpMods.SetEnabled(root,"Missing.asi",false),"a mod that does not exist");
            Expect<DirectoryNotFoundException>(()=>LarpMods.SetEnabled(Path.Combine(scratch,"no-such-mods"),"Alpha.asi",false),"a mods folder that does not exist");

            var missing=LarpMods.Enumerate(Path.Combine(scratch,"absent-mods"));
            Check(missing.Enabled.Length==0&&missing.Disabled.Length==0,"a missing mods folder should enumerate empty");

            // A file symlink needs Developer Mode or elevation; when it can be made, a linked
            // mod must be listed as unsafe and never renamed.
            string link=Path.Combine(root,"Link.asi");
            bool linked=false;
            try {linked=File.Exists(Path.Combine(root,"Alpha.asi"))&&CreateFileLink(link,Path.Combine(root,"Alpha.asi"));} catch(IOException) {} catch(UnauthorizedAccessException) {}
            if(linked) {
                var withLink=LarpMods.Enumerate(root);
                Check(withLink.Unsafe.Contains("Link.asi"),"a linked mod should be reported unsafe");
                Check(!withLink.Enabled.Contains("Link.asi"),"a linked mod should not be listed as enabled");
                Expect<IOException>(()=>LarpMods.SetEnabled(root,"Link.asi",false),"toggling a linked mod");
            }
            // A junction as the mods root is refused.
            string target=Path.Combine(scratch,"mods-target"),junction=Path.Combine(scratch,"mods-junction");
            Directory.CreateDirectory(target);
            if(TryJunction(junction,target)) {
                Expect<InvalidOperationException>(()=>LarpMods.Enumerate(junction),"enumerating a junction as the mods root");
            }
        }

        static bool CreateFileLink(string link,string target) {
            try {File.CreateSymbolicLink(link,target);return File.Exists(link)&&(File.GetAttributes(link)&FileAttributes.ReparsePoint)!=0;}
            catch(IOException) {return false;} catch(UnauthorizedAccessException) {return false;} catch(PlatformNotSupportedException) {return false;}
        }

        static bool TryJunction(string link,string target) {
            try {
                var plan=new ProcessStartInfo("cmd.exe") {UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true};
                plan.Arguments="/d /c mklink /J \""+link+"\" \""+target+"\"";
                using(var child=Process.Start(plan)) {
                    child.StandardOutput.ReadToEnd();child.StandardError.ReadToEnd();child.WaitForExit();
                    return child.ExitCode==0&&Directory.Exists(link)&&(File.GetAttributes(link)&FileAttributes.ReparsePoint)!=0;
                }
            } catch(Exception) {return false;}
        }

        static void RemoveJunction(string link) {
            try {
                if(!Directory.Exists(link))return;
                var plan=new ProcessStartInfo("cmd.exe") {UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true,CreateNoWindow=true};
                plan.Arguments="/d /c rmdir \""+link+"\"";
                using(var child=Process.Start(plan)) {child.StandardOutput.ReadToEnd();child.StandardError.ReadToEnd();child.WaitForExit();}
            } catch(Exception) {}
        }

        // --- path rules ---

        static void PathChecks() {
            Check(SafeRelative("plugins/vise-menu.asi")&&SafeRelative("mods/common/data/handling.meta")&&SafeRelative("profiles/1.0.2.1.json"),"plain bundle paths should be accepted");
            foreach(string bad in new[] {"../evil.dll","a/../../b","/abs/path","C:/windows/x.dll","a//b","a/./b","a/","a\\b","mods/con.txt","plugins/trailing./x.asi","plugins/trailing /x.asi","plugins/a:b.asi","plugins/bad\u0001.asi","plugins/bad?.asi",""})
                Check(!SafeRelative(bad),"unsafe bundle path accepted: "+bad);
            Check(SafeModName("MyMod.asi")&&SafeModName("MyMod.dll")&&SafeModName("my mod 2.asi"),"plain mod names should be accepted");
            foreach(string bad in new[] {"MyMod","MyMod.txt","../MyMod.asi","dir/MyMod.asi","dir\\MyMod.asi","MyMod.asi","nul.asi","COM1.dll","MyMod.asi ","MyMod.?asi"})
                if(bad!="MyMod.asi")Check(!SafeModName(bad),"unsafe mod name accepted: "+bad);
        }

        // --- bundle verification and the installer command ---

        static string ManifestText(string schema="vise.bundle_manifest.v1",string platform="windows-x64",string entry="xinput1_4.dll",bool kelvaroq=false,string pluginsJson="[\"plugins/.disabled/hello.asi\", \"plugins/vise-menu.asi\"]",string compatJson="[\"ViceHook.dll\"]") {
            string entryLine=kelvaroq?"  \"entry_hook\": \"vise_kelvaroq_hook.dll\",\n":"  \"entry_proxy\": \""+entry+"\",\n";
            return "{\n  \"schema\": \""+schema+"\",\n  \"version\": \"1.0.1\",\n  \"platform\": \""+platform+"\",\n  \"target_build\": \"1.0.2.1\",\n  \"abi\": \"1.1\",\n  \"vicehook_abi\": \"0.34.0\",\n  \"features\": [\"packages\"],\n"+entryLine+
                "  \"core_library\": \"vise_core.dll\",\n  \"compat_libraries\": "+compatJson+",\n  \"bundled_plugins\": "+pluginsJson+",\n  \"preserved_user_files\": [\"vise.ini\", \"plugins/vise-menu-settings.json\", \"plugins/vise-mnk.ini\", \"plugins/locales/\"]\n}\n";
        }

        // A synthetic bundle tree. Its xinput1_4.dll / vise_core.dll are placeholder bytes
        // that are hashed, never loaded, and Install-VISE.cmd is a placeholder script that
        // is never started by this self-test: what is checked here is the verification and
        // command construction that precede any installer run.
        static Dictionary<string,byte[]> BundleFiles(string manifest=null) {
            Func<string,byte[]> text=value=>new UTF8Encoding(false).GetBytes(value);
            return new Dictionary<string,byte[]>(StringComparer.Ordinal) {
                {"xinput1_4.dll",text("not-a-real-proxy-fixture")},
                {"vise_core.dll",text("not-a-real-core-fixture")},
                {"ViceHook.dll",text("not-a-real-vicehook-fixture")},
                {"ViceHook.ini",text("[keys]\r\nreload_key=145\r\n")},
                {"vise.ini",text("[vise]\ntick_hz = 60\n")},
                {"vise-bundle.json",text(manifest??ManifestText())},
                {"Install-VISE.cmd",text("@echo off\r\nrem fixture placeholder; this self-test never runs an installer\r\n")},
                {"profiles/1.0.2.1.json",text("{\"placeholder\":true}\n")},
                {"plugins/vise-menu.asi",text("fixture menu")},
                {"plugins/.disabled/hello.asi",text("fixture hello")},
                {"plugins/locales/README.txt",text("fixture locales")},
                {"scripts/examples/reminder.luau",text("-- fixture script\n")},
                {"mods/README.txt",text("fixture readme")},
                {"mods/stream/README.txt",text("fixture readme")},
                {"licenses/VISE.txt",text("MIT fixture notice\n")},
                {"licenses/Luau.txt",text("Luau fixture notice\n")},
                {"tools/vise-manage.py",text("# fixture tool\n")}
            };
        }

        static void MakeBundle(string dir,Dictionary<string,byte[]> files) {
            Directory.CreateDirectory(dir);
            var sums=new StringBuilder();
            foreach(var pair in files.OrderBy(pair=>pair.Key,StringComparer.Ordinal)) {
                string path=Path.Combine(dir,pair.Key.Replace('/','\\'));
                Directory.CreateDirectory(Path.GetDirectoryName(path));
                File.WriteAllBytes(path,pair.Value);
                sums.Append(Hex(SHA256.HashData(pair.Value))).Append("  ").Append(pair.Key).Append('\n');
            }
            File.WriteAllText(Path.Combine(dir,ChecksumListName),sums.ToString(),new UTF8Encoding(false));
        }

        static void RewriteSums(string dir,Func<string,string> edit) {
            string path=Path.Combine(dir,ChecksumListName);
            File.WriteAllText(path,edit(File.ReadAllText(path)),new UTF8Encoding(false));
        }

        static void BundleChecks(string scratch) {
            string good=Path.Combine(scratch,"bundle-good");
            MakeBundle(good,BundleFiles());
            var bundle=VerifyBundle(good);
            Check(bundle.EntryProxy=="xinput1_4.dll"&&bundle.CoreLibrary=="vise_core.dll","bundle manifest identity should be read");
            Check(bundle.Version=="1.0.1","bundle version should be read");
            Check(bundle.InstallerChecksummed,"a complete bundle should cover Install-VISE.cmd in its checksums");
            Check(bundle.BundledPlugins.Length==2&&bundle.BundledPlugins.Contains("plugins/vise-menu.asi"),"bundled plugins should be read");
            Check(bundle.ChecksummedFiles.Contains("xinput1_4.dll")&&bundle.ChecksummedFiles.Contains("scripts/examples/reminder.luau"),"checksummed files should be listed");

            // Manifest identity.
            string dir=Path.Combine(scratch,"bundle-bad-schema");
            MakeBundle(dir,BundleFiles(ManifestText(schema:"vise.bundle_manifest.v0")));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a manifest with the wrong schema");
            dir=Path.Combine(scratch,"bundle-linux");
            MakeBundle(dir,BundleFiles(ManifestText(platform:"linux-x64")));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a Linux bundle");
            dir=Path.Combine(scratch,"bundle-kelvaroq");
            MakeBundle(dir,BundleFiles(ManifestText(kelvaroq:true)));
            try {VerifyBundle(dir);throw new Exception("VISE helper self-test failed: a Kelvaroq hook bundle should be refused.");}
            catch(InvalidDataException error) {Check(error.Message.Contains("xinput1_4.dll"),"the Kelvaroq refusal should name the runner bundle");}
            dir=Path.Combine(scratch,"bundle-ghost-plugin");
            MakeBundle(dir,BundleFiles(ManifestText(pluginsJson:"[\"plugins/ghost.asi\"]")));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a manifest listing a plugin that is not in the bundle");

            // Content checks: tampered files, missing files, unlisted required files.
            dir=Path.Combine(scratch,"bundle-tampered-core");
            MakeBundle(dir,BundleFiles());
            File.AppendAllText(Path.Combine(dir,"vise_core.dll"),"x");
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a tampered vise_core.dll");
            dir=Path.Combine(scratch,"bundle-tampered-installer");
            MakeBundle(dir,BundleFiles());
            File.AppendAllText(Path.Combine(dir,"Install-VISE.cmd"),"rem tampered\r\n");
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a tampered Install-VISE.cmd");
            dir=Path.Combine(scratch,"bundle-missing-file");
            MakeBundle(dir,BundleFiles());
            File.Delete(Path.Combine(dir,"scripts","examples","reminder.luau"));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a file listed in SHA256SUMS.txt but missing");
            dir=Path.Combine(scratch,"bundle-unlisted-required");
            MakeBundle(dir,BundleFiles());
            RewriteSums(dir,text=>string.Join("\n",text.Split('\n').Where(line=>!line.EndsWith("  xinput1_4.dll",StringComparison.Ordinal)).ToArray()));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a required file with no checksum");
            dir=Path.Combine(scratch,"bundle-traversal");
            MakeBundle(dir,BundleFiles());
            RewriteSums(dir,text=>text+new string('a',64)+"  ../evil.dll\n");
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a traversal path in SHA256SUMS.txt");
            dir=Path.Combine(scratch,"bundle-duplicate");
            MakeBundle(dir,BundleFiles());
            RewriteSums(dir,text=>text+text.Split('\n')[0]+"\n");
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a duplicate SHA256SUMS.txt entry");
            dir=Path.Combine(scratch,"bundle-no-sums");
            MakeBundle(dir,BundleFiles());
            File.Delete(Path.Combine(dir,ChecksumListName));
            Expect<InvalidDataException>(()=>VerifyBundle(dir),"a bundle without SHA256SUMS.txt");

            // The installer is missing from the checksum list: the list cannot vouch for the
            // code that would run, so installing needs an explicit trust decision and the
            // refusal happens before the VISE folder is touched.
            dir=Path.Combine(scratch,"bundle-unchecked-installer");
            MakeBundle(dir,BundleFiles());
            RewriteSums(dir,text=>string.Join("\n",text.Split('\n').Where(line=>!line.EndsWith("  Install-VISE.cmd",StringComparison.Ordinal)).ToArray()));
            var uncheckedBundle=VerifyBundle(dir);
            Check(!uncheckedBundle.InstallerChecksummed,"an installer missing from the checksums should be reported as uncovered");
            string home=Path.Combine(scratch,"vise-unchecked-home"),runtime=Path.Combine(scratch,"runtime-unchecked");
            Put(runtime,"larp.exe","runtime-exe");
            try {InstallVise(dir,home,Path.Combine(runtime,"larp.exe"),null);throw new Exception("VISE helper self-test failed: an uncovered installer should be refused by default.");}
            catch(InvalidDataException error) {
                Check(error.Message.Contains("Install-VISE.cmd")&&error.Message.IndexOf("trust",StringComparison.OrdinalIgnoreCase)>=0,"the refusal should explain the trust boundary");
            }
            Check(!Directory.Exists(home),"a refused install must not create the VISE folder");
            Check(File.ReadAllText(Path.Combine(runtime,"larp.exe"))=="runtime-exe","a refused install must not touch the runtime");

            // The command line survives spaces because cmd's /s /c ""script" args" form is
            // used, redirects all three streams, and carries no inherited VISE_* choices.
            var spacedBundle=Path.Combine(scratch,"bundle with space");
            MakeBundle(spacedBundle,BundleFiles());
            var spaced=VerifyBundle(spacedBundle);
            string spacedHome=Path.Combine(scratch,"vise home with space");
            string previousMenu=Environment.GetEnvironmentVariable("VISE_MENU");
            try {
                Environment.SetEnvironmentVariable("VISE_MENU","kerosene");
                var plan=BuildInstallerPlan(spaced,spacedHome);
                string want="/d /s /c \"\""+Path.Combine(spacedBundle,"Install-VISE.cmd")+"\" /install \""+spacedHome+"\"\"";
                Check(plan.Arguments==want,"the installer command line should quote both paths for cmd");
                Check(plan.UseShellExecute==false&&plan.CreateNoWindow&&plan.RedirectStandardInput&&plan.RedirectStandardOutput&&plan.RedirectStandardError,"the installer plan should be a hidden redirected non-shell process");
                Check(plan.WorkingDirectory==spacedBundle,"the installer should run from the bundle folder");
                Check(!plan.EnvironmentVariables.Keys.Cast<string>().Any(key=>key.StartsWith("VISE_",StringComparison.OrdinalIgnoreCase)),"inherited VISE_* variables should not reach the installer");
            } finally {Environment.SetEnvironmentVariable("VISE_MENU",previousMenu);}
            Expect<ArgumentException>(()=>BuildInstallerPlan(spaced,Path.Combine(scratch,"vise%20home")),"a VISE path containing %");
        }

        // --- installed-folder checks ---

        static void HomeChecks(string scratch) {
            string home=Path.Combine(scratch,"home-basic");
            MakeInstalledHome(home);
            VerifyInstalledHome(home);
            Check(IsInstalled(home)&&ProxyEnabled(home),"an installed home should be detected with an active proxy");

            string broken=Path.Combine(scratch,"home-no-core");
            MakeInstalledHome(broken);
            File.Delete(Path.Combine(broken,"vise_core.dll"));
            Expect<InvalidDataException>(()=>VerifyInstalledHome(broken),"a home without vise_core.dll");

            broken=Path.Combine(scratch,"home-both-proxies");
            MakeInstalledHome(broken);
            File.Copy(Path.Combine(broken,"xinput1_4.dll"),Path.Combine(broken,"xinput1_4.dll.off"));
            Expect<InvalidDataException>(()=>VerifyInstalledHome(broken),"a home with both proxy states");

            broken=Path.Combine(scratch,"home-no-proxy");
            MakeInstalledHome(broken);
            File.Delete(Path.Combine(broken,"xinput1_4.dll"));
            Expect<InvalidDataException>(()=>VerifyInstalledHome(broken),"a home without a proxy");

            broken=Path.Combine(scratch,"home-no-manifest");
            MakeInstalledHome(broken);
            File.Delete(Path.Combine(broken,".vise-install-manifest.json"));
            Expect<InvalidDataException>(()=>VerifyInstalledHome(broken),"a home without the installer record");

            broken=Path.Combine(scratch,"home-no-profiles");
            MakeInstalledHome(broken);
            File.Delete(Path.Combine(broken,"profiles","1.0.2.1.json"));
            Expect<InvalidDataException>(()=>VerifyInstalledHome(broken),"a home without title profiles");

            Expect<InvalidOperationException>(()=>VerifyInstalledHome(Path.Combine(scratch,"home-absent")),"a home that does not exist");

            string offHome=Path.Combine(scratch,"home-proxy-off");
            MakeInstalledHome(offHome);
            File.Move(Path.Combine(offHome,"xinput1_4.dll"),Path.Combine(offHome,"xinput1_4.dll.off"));
            VerifyInstalledHome(offHome);
            Check(IsInstalled(offHome)&&!ProxyEnabled(offHome),"a .off proxy should count as installed but disabled");

            string plain=Path.Combine(scratch,"plain-runtime-folder");
            Directory.CreateDirectory(plain);
            Put(plain,"larp.exe","plain-exe");
            Check(!IsRuntimeActive(plain),"a runtime folder without the proxy should not report VISE active");
            Put(plain,"vise_core.dll","plain-core");
            Check(!IsRuntimeActive(plain),"a runtime folder without the proxy should not report VISE active even with the core present");
            Put(plain,"xinput1_4.dll","plain-proxy");
            Check(IsRuntimeActive(plain),"a runtime folder with the proxy and core should report VISE active");
        }

        // The installed layout the official installer leaves in its target folder, plus
        // user settings, plugins, scripts and mods and a few things that must never be
        // copied (a runner exe, a shader folder, installer files, a log).
        static void MakeInstalledHome(string home) {
            Directory.CreateDirectory(home);
            Put(home,"xinput1_4.dll","fixture-installed-proxy");
            Put(home,"vise_core.dll","fixture-installed-core");
            Put(home,"ViceHook.dll","fixture-installed-vicehook");
            Put(home,"ViceHook.ini","[keys]\r\nreload_key=145\r\n");
            Put(home,"vise-bundle.json",ManifestText());
            Put(home,"vise.ini","[vise]\ntick_hz = 30\n# player edit kept by the installer\n");
            Put(home,".vise-install-manifest.json","{\n  \"schema\": \"vise.installer_manifest.v1\",\n  \"installed_files\": [\"xinput1_4.dll\", \"vise_core.dll\", \"plugins/vise-menu.asi\"],\n  \"file_hashes\": {}\n}\n");
            Put(home,"profiles/1.0.2.1.json","{\"placeholder\":true}\n");
            Put(home,"plugins/vise-menu.asi","fixture installed menu");
            Put(home,"plugins/vise-luau.asi","fixture installed luau");
            Put(home,"plugins/.disabled/hello.asi","fixture disabled hello");
            Put(home,"plugins/locales/README.txt","locales readme");
            Put(home,"scripts/examples/reminder.luau","-- installed example\n");
            Put(home,"tools/vise-manage.py","# installed tool\n");
            Put(home,"mods/README.txt","mods readme");
            Put(home,"mods/stream/README.txt","stream readme");
            // Player-owned state.
            Put(home,"plugins/vise-menu-settings.json","{\n  \"version\": 1,\n  \"ui\": {\"toggle_vk\": 36}\n}\n");
            Put(home,"plugins/vise-mnk.ini","[keys]\nmenu=36\n");
            Put(home,"plugins/MyMod.asi","player plugin");
            Put(home,"scripts/myscript.luau","-- player script\n");
            Put(home,"mods/stream/adder.zdr","player addon");
            Put(home,"mods/common/data/handling.meta","player meta");
            Put(home,"packages/MyPack/manifest.json","{\"pack\":\"mine\"}\n");
            // Never copied into a runtime folder.
            Put(home,"larp.exe","home-stale-runner-exe");
            Put(home,"shader-replace/nvidia-od/abc.dxil","home replacement shader");
            Put(home,"Install-VISE.cmd","@echo off\r\nrem fixture\r\n");
            Put(home,"optional/kerosene.zip","fixture zip");
            Put(home,"vise.log","stale log line");
            Put(home,"licenses/VISE.txt","MIT fixture");
            Put(home,"README.md","readme fixture");
            Put(home,"mods/BadNested.asi","native mod placed in VISE's VFS mods folder");
            Put(home,"xinput1_4.dll.pre-vise.bak","old proxy backup");
            Put(home,"plugins/.vise-old-fixture","installer leftover");
        }

        static void MakeRuntime(string dir) {
            Directory.CreateDirectory(dir);
            Put(dir,"larp.exe","runtime-larp-exe");
            Put(dir,"LARP-LICENSE","runtime licence");
            Put(dir,"shader-replace/nvidia-od/abc.dxil","runtime replacement shader");
        }

        // --- preserved user files ---

        static void PreservedChecks(string scratch) {
            string home=Path.Combine(scratch,"home-preserved");
            MakeInstalledHome(home);
            var bundle=VerifyBundle(MakeFreshBundle(scratch,"bundle-preserved"));
            var snapshot=SnapshotPreserved(home,bundle.ChecksummedFiles);
            Check(snapshot.ContainsKey("vise.ini")&&snapshot.ContainsKey("plugins/vise-menu-settings.json")&&snapshot.ContainsKey("plugins/MyMod.asi")&&snapshot.ContainsKey("scripts/myscript.luau")&&snapshot.ContainsKey("mods/stream/adder.zdr")&&snapshot.ContainsKey("packages/MyPack/manifest.json"),
                "player settings, plugins, scripts and mods should be in the preserved snapshot");
            Check(!snapshot.ContainsKey("plugins/vise-menu.asi")&&!snapshot.ContainsKey("scripts/examples/reminder.luau"),"files the bundle ships should not be in the preserved snapshot");
            Check(!snapshot.ContainsKey("larp.exe")&&!snapshot.ContainsKey("vise.log"),"runner files and logs should not be in the preserved snapshot");
            // A plugin VISE installed and may retire on an upgrade (the official installer
            // moves a previously installed plugins/Kerosene.asi to .disabled/) is not the
            // player's to protect, while the user files it promises to keep are.
            Put(home,"plugins/Kerosene.asi","vise-installed kerosene");
            Put(home,".vise-install-manifest.json","{\n  \"schema\": \"vise.installer_manifest.v1\",\n  \"installed_files\": [\"xinput1_4.dll\", \"vise_core.dll\", \"plugins/vise-menu.asi\", \"plugins/Kerosene.asi\", \"vise.ini\", \"plugins/vise-menu-settings.json\"],\n  \"file_hashes\": {}\n}\n");
            var recorded=SnapshotPreserved(home,bundle.ChecksummedFiles);
            Check(recorded.ContainsKey("vise.ini")&&recorded.ContainsKey("plugins/vise-menu-settings.json"),"user files VISE installed should still be preserved");
            Check(!recorded.ContainsKey("plugins/Kerosene.asi"),"a VISE-installed plugin the installer may retire should not be preserved");
            Check(recorded.ContainsKey("plugins/MyMod.asi")&&recorded.ContainsKey("plugins/vise-mnk.ini"),"player plugins should still be preserved");
            File.Move(Path.Combine(home,"plugins/Kerosene.asi"),Path.Combine(home,"plugins",".disabled","Kerosene.asi"));
            VerifyPreserved(home,recorded);

            Put(home,".vise-install-manifest.json","{\n  \"schema\": \"vise.installer_manifest.v1\",\n  \"installed_files\": [\"xinput1_4.dll\", \"vise_core.dll\", \"plugins/vise-menu.asi\"],\n  \"file_hashes\": {}\n}\n");
            var fresh=SnapshotPreserved(home,bundle.ChecksummedFiles);
            VerifyPreserved(home,fresh);
            File.AppendAllText(Path.Combine(home,"vise.ini"),"# changed\r\n");
            Expect<IOException>(()=>VerifyPreserved(home,fresh),"a changed preserved config");
            File.Delete(Path.Combine(home,"plugins","MyMod.asi"));
            Expect<IOException>(()=>VerifyPreserved(home,fresh),"a removed preserved plugin");
        }

        static string MakeFreshBundle(string scratch,string name) {
            string dir=Path.Combine(scratch,name);
            MakeBundle(dir,BundleFiles());
            return dir;
        }

        // --- copying into the runtime folder ---

        static void SyncChecks(string scratch) {
            string home=Path.Combine(scratch,"home-sync"),runtime=Path.Combine(scratch,"runtime-sync");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string exe=Path.Combine(runtime,"larp.exe");
            string runtimeExeHash=Hash(exe);

            var result=SynchronizeRuntime(home,exe,null);
            Check(result.Added>10&&result.Preserved.Count==0,"a first copy into a fresh runtime should add the VISE files");
            Check(File.Exists(Path.Combine(runtime,"xinput1_4.dll"))&&File.Exists(Path.Combine(runtime,"vise_core.dll")),"the proxy and core should be copied beside larp.exe");
            Check(IsRuntimeActive(runtime),"the runtime should report VISE active");
            Check(File.ReadAllText(Path.Combine(runtime,"vise.ini")).Contains("tick_hz = 30"),"the player's vise.ini should arrive in the runtime");
            Check(File.ReadAllText(Path.Combine(runtime,"plugins","vise-menu-settings.json")).Contains("36"),"the player's menu settings should arrive in the runtime");
            Check(File.Exists(Path.Combine(runtime,"plugins",".disabled","hello.asi")),"the disabled plugin state should arrive in the runtime");
            Check(File.Exists(Path.Combine(runtime,"plugins","MyMod.asi"))&&File.Exists(Path.Combine(runtime,"scripts","myscript.luau")),"the player's own plugin and script should arrive in the runtime");
            Check(File.Exists(Path.Combine(runtime,"mods","stream","adder.zdr"))&&File.Exists(Path.Combine(runtime,"mods","common","data","handling.meta")),"VISE mod overrides should arrive in the runtime");
            Check(File.Exists(Path.Combine(runtime,"packages","MyPack","manifest.json")),"VISE packages should arrive in the runtime");

            Check(File.ReadAllText(exe)=="runtime-larp-exe"&&Hash(exe)==runtimeExeHash,"larp.exe in the runtime must never be replaced");
            Check(File.ReadAllText(Path.Combine(runtime,"shader-replace","nvidia-od","abc.dxil"))=="runtime replacement shader","the runtime's shader folder must be untouched");
            Check(File.ReadAllText(Path.Combine(runtime,"LARP-LICENSE"))=="runtime licence","the runtime licence must be untouched");
            Check(File.Exists(Path.Combine(runtime,"licenses","VISE.txt")),"the VISE licence notice should travel with the copied binaries");
            foreach(string never in new[] {"Install-VISE.cmd","vise.log","README.md","tools/vise-manage.py","optional/kerosene.zip"})
                Check(!File.Exists(Path.Combine(runtime,never.Replace('/','\\'))),"the runtime must not receive "+never);
            Check(File.ReadAllText(Path.Combine(runtime,"shader-replace","nvidia-od","abc.dxil"))=="runtime replacement shader","the VISE folder's shader folder must never be copied over the runtime's");
            Check(!File.Exists(Path.Combine(runtime,"mods","BadNested.asi")),"native mods in VISE's mods folder must not be copied where larp would load them twice");
            Check(!File.Exists(Path.Combine(runtime,"xinput1_4.dll.pre-vise.bak"))&&!File.Exists(Path.Combine(runtime,"plugins",".vise-old-fixture")),"installer backups and leftovers must not be copied");
            Check(File.Exists(Path.Combine(runtime,".vise-sync-manifest.txt")),"a sync manifest should record what was copied");
            Check(IsSynchronized(home,exe)&&EnsureSynchronized(home,exe)==null,"a second sync should be a no-op");

            // Disabling in the VISE folder is carried over: the active copy this helper made
            // is removed and the .off state appears, with the player's mods untouched.
            File.Move(Path.Combine(home,"xinput1_4.dll"),Path.Combine(home,"xinput1_4.dll.off"));
            File.Move(Path.Combine(home,"plugins","vise-luau.asi"),Path.Combine(home,"plugins",".disabled","vise-luau.asi"));
            var disabled=SynchronizeRuntime(home,exe,null);
            Check(!File.Exists(Path.Combine(runtime,"xinput1_4.dll"))&&File.Exists(Path.Combine(runtime,"xinput1_4.dll.off")),"a disabled proxy should replace the active copy in the runtime");
            Check(!File.Exists(Path.Combine(runtime,"plugins","vise-luau.asi"))&&File.Exists(Path.Combine(runtime,"plugins",".disabled","vise-luau.asi")),"a disabled plugin should be disabled in the runtime");
            Check(disabled.Removed>=2&&!IsRuntimeActive(runtime),"disabling should remove the active runtime copies and report them");
            Check(File.Exists(Path.Combine(runtime,"plugins","MyMod.asi"))&&File.Exists(Path.Combine(runtime,"mods","stream","adder.zdr")),"disabling VISE must not remove the player's mods");

            // Re-enabling is the same toggle in reverse.
            File.Move(Path.Combine(home,"xinput1_4.dll.off"),Path.Combine(home,"xinput1_4.dll"));
            SynchronizeRuntime(home,exe,null);
            Check(IsRuntimeActive(runtime)&&!File.Exists(Path.Combine(runtime,"xinput1_4.dll.off")),"re-enabling should restore the active proxy and remove the .off copy");
            Check(File.Exists(Path.Combine(home,"xinput1_4.dll"))&&File.Exists(Path.Combine(home,"plugins","MyMod.asi")),"the VISE folder keeps its own files and the player's mods through a toggle");

            // A file the player edited inside the runtime folder is kept, not overwritten.
            string runtimeIni=Path.Combine(runtime,"vise.ini");
            File.WriteAllText(runtimeIni,"[vise]\ntick_hz = 45\n# edited inside the runtime folder\n");
            Put(home,"vise.ini","[vise]\ntick_hz = 60\n# updated in the VISE folder\n");
            var kept=SynchronizeRuntime(home,exe,null);
            Check(kept.Preserved.Contains("vise.ini"),"a file edited in the runtime folder should be reported as preserved");
            Check(File.ReadAllText(runtimeIni).Contains("tick_hz = 45"),"a file edited in the runtime folder should not be overwritten");
            Check(!File.ReadAllText(Path.Combine(runtime,".vise-sync-manifest.txt")).Contains(" vise.ini\n"),"a preserved file should no longer be recorded as ours");
            Check(File.ReadAllText(Path.Combine(runtime,"plugins","vise-menu-settings.json")).Contains("36"),"other player settings should stay in place");

            // A new runtime folder (a larp update replaces the hashed folder) starts empty
            // again, so the sync recreates it from the VISE folder: installed files, player
            // settings, plugins and disables all arrive. The edit made inside the old
            // runtime folder was kept there and is not the VISE folder's copy to carry over.
            string next=Path.Combine(scratch,"runtime-sync-next");
            MakeRuntime(next);
            var updated=SynchronizeRuntime(home,Path.Combine(next,"larp.exe"),null);
            Check(updated.Added>10&&File.Exists(Path.Combine(next,"xinput1_4.dll"))&&File.Exists(Path.Combine(next,"plugins","MyMod.asi"))&&File.Exists(Path.Combine(next,"plugins","vise-menu-settings.json")),"a new runtime folder should receive the installed files and player state");
            Check(File.ReadAllText(Path.Combine(next,"vise.ini")).Contains("tick_hz = 60"),"a new runtime folder should receive the VISE folder's current configuration");

            // A failure part-way through restores everything a successful step changed.
            string broken=Path.Combine(scratch,"runtime-rollback");
            MakeRuntime(broken);
            string brokenExe=Path.Combine(broken,"larp.exe");
            SynchronizeRuntime(home,brokenExe,null);
            string iniBefore=File.ReadAllText(Path.Combine(broken,"vise.ini"));
            string coreHash=Hash(Path.Combine(broken,"vise_core.dll"));
            string manifestBefore=File.ReadAllText(Path.Combine(broken,".vise-sync-manifest.txt"));
            File.Delete(Path.Combine(broken,"vise_core.dll"));
            Directory.CreateDirectory(Path.Combine(broken,"vise_core.dll")); // a folder where the core file belongs
            Put(home,"vise.ini","[vise]\ntick_hz = 75\n");
            Put(home,"scripts/rollback-only.luau","-- added in the failing run\n");
            Expect<IOException>(()=>SynchronizeRuntime(home,brokenExe,null),"a copy blocked by a folder where a file belongs");
            Check(File.ReadAllText(Path.Combine(broken,"vise.ini"))==iniBefore,"a failed copy should restore an overwritten file");
            Check(!File.Exists(Path.Combine(broken,"scripts","rollback-only.luau")),"a failed copy should remove files it added");
            Check(File.ReadAllText(Path.Combine(broken,".vise-sync-manifest.txt"))==manifestBefore,"a failed copy should restore the sync manifest");
            Check(File.Exists(Path.Combine(broken,"plugins","MyMod.asi")),"a failed copy should leave earlier files alone");
            Check(coreHash==Hash(Path.Combine(home,"vise_core.dll")),"the VISE folder core should be unchanged");
            Check(!Directory.EnumerateDirectories(broken,".vise-sync-backup-*").Any(),"a failed copy should clean up its backup folder");
        }

        // --- the active-runtime guard ---

        static void GuardChecks(string scratch) {
            string home=Path.Combine(scratch,"home-guard"),runtime=Path.Combine(scratch,"runtime-guard");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string exe=Path.Combine(runtime,"larp.exe");
            // The Windows loader opens an image with read share plus delete share. A read
            // open requesting no sharing fails while such a handle exists, which is what the
            // guard relies on.
            using(var loader=new FileStream(exe,FileMode.Open,FileAccess.Read,FileShare.Read|FileShare.Delete)) {
                try {SynchronizeRuntime(home,exe,null);throw new Exception("VISE helper self-test failed: a runtime in use should be refused.");}
                catch(IOException error) {Check(error.Message.Contains("Close Night Drive"),"the in-use refusal should say to close the game");}
                Check(!File.Exists(Path.Combine(runtime,"xinput1_4.dll")),"a refused sync must not write anything");
            }
            SynchronizeRuntime(home,exe,null);
            File.Move(Path.Combine(home,"xinput1_4.dll"),Path.Combine(home,"xinput1_4.dll.off"));
            using(var loaded=new FileStream(Path.Combine(runtime,"vise_core.dll"),FileMode.Open,FileAccess.Read,FileShare.Read|FileShare.Delete)) {
                Expect<IOException>(()=>SynchronizeRuntime(home,exe,null),"a runtime holding vise_core.dll");
            }
            Check(File.Exists(Path.Combine(runtime,"xinput1_4.dll")),"a refused sync should leave the runtime as it was");
            // After the handle is gone the same call succeeds.
            var result=SynchronizeRuntime(home,exe,null);
            Check(result.Removed>0&&!File.Exists(Path.Combine(runtime,"xinput1_4.dll")),"the sync should succeed once the runtime is idle");

            string empty=Path.Combine(scratch,"home-guard-absent");
            Check(ProcessesIn(runtime).Length==0,"no process should be reported as running from an idle scratch runtime");
            Check(!IsRuntimeImageRunning(exe),"an idle runtime should not report a running image");
            // A real process image in a folder is found by the process scan, and its own image
            // file refuses a write open - the two checks that back up the handle probe when
            // Windows has already closed the loader's handle. cmd.exe is copied into a scratch
            // folder and started with /c exit, so no Night Drive launcher or game is involved.
            string imageDir=Path.Combine(scratch,"image-guard");
            Directory.CreateDirectory(imageDir);
            string probeExe=Path.Combine(imageDir,"probe-guard.exe");
            File.Copy(Path.Combine(Environment.SystemDirectory,"cmd.exe"),probeExe,true);
            File.Copy(exe,Path.Combine(imageDir,"larp.exe"),true);
            using(var probe=Process.Start(new ProcessStartInfo(probeExe) {Arguments="/d /c ping -n 3 127.0.0.1 >nul",UseShellExecute=false,CreateNoWindow=true,RedirectStandardInput=true,RedirectStandardOutput=true,RedirectStandardError=true})) {
                probe.StandardInput.Close();
                var deadline=DateTime.UtcNow.AddSeconds(10);
                while(DateTime.UtcNow<deadline&&ProcessesIn(imageDir).Length==0)System.Threading.Thread.Sleep(50);
                Check(ProcessesIn(imageDir).Length>0,"a running process image should be found in its folder");
                Check(IsRuntimeImageRunning(Path.Combine(imageDir,"larp.exe")),"a runtime folder with a running image should be reported as active");
                // The running image holds the folder, so a sync must refuse even though this
                // file was created by the test and has no exclusive handle.
                Expect<IOException>(()=>SynchronizeRuntime(home,Path.Combine(imageDir,"larp.exe"),null),"a runtime folder with a running image");
                probe.WaitForExit(10000);
            }
            Check(ProcessesIn(imageDir).Length==0,"the process scan should come back empty after the probe exits");

            Expect<InvalidOperationException>(()=>SynchronizeRuntime(empty,exe,null),"a sync with no VISE installation");
            Expect<FileNotFoundException>(()=>SynchronizeRuntime(home,Path.Combine(scratch,"no-runtime","larp.exe"),null),"a sync with no runtime executable");
            Put(runtime,"notlarp.exe","not the larp runtime");
            Expect<InvalidOperationException>(()=>SynchronizeRuntime(home,Path.Combine(runtime,"notlarp.exe"),null),"a sync against an executable that is not larp.exe");
            Expect<InvalidOperationException>(()=>SynchronizeRuntime(home,Path.Combine(home,"larp.exe"),null),"a sync of a folder into itself");
        }

        // A junction inside the VISE folder must stop a sync rather than be followed.
        static void LoopbackChecks(string scratch) {
            string home=Path.Combine(scratch,"home-link"),runtime=Path.Combine(scratch,"runtime-link");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string target=Path.Combine(scratch,"link-target");
            Directory.CreateDirectory(target);
            Put(target,"payload.asi","from a linked folder");
            string junction=Path.Combine(home,"plugins","linked");
            if(!TryJunction(junction,target))return;
            try {Expect<InvalidDataException>(()=>SynchronizeRuntime(home,Path.Combine(runtime,"larp.exe"),null),"a linked folder inside the VISE folder");}
            finally {RemoveJunction(junction);}
            Check(!File.Exists(Path.Combine(runtime,"plugins","linked","payload.asi")),"a linked folder must never be followed into the runtime");
            // With the junction gone the same tree syncs.
            var result=SynchronizeRuntime(home,Path.Combine(runtime,"larp.exe"),null);
            Check(result.Added>0&&File.Exists(Path.Combine(runtime,"xinput1_4.dll")),"the runtime should sync once the link is gone");

            string homeLink=Path.Combine(scratch,"home-junction");
            string real=Path.Combine(scratch,"home-junction-target");
            MakeInstalledHome(real);
            if(TryJunction(homeLink,real)) {
                try {Expect<InvalidDataException>(()=>VerifyInstalledHome(homeLink),"a junction as the VISE folder");}
                finally {RemoveJunction(homeLink);}
            }
        }

        // --- launcher environment policy ---

        static void EnvChecks() {
            var plan=new ProcessStartInfo();
            ApplyEnvironment(plan,false);
            Check(plan.EnvironmentVariables[NoBootstrapVariable]=="1","a disabled VISE should set "+NoBootstrapVariable+"=1 for the plan");
            ApplyEnvironment(plan,true);
            Check(!plan.EnvironmentVariables.ContainsKey(NoBootstrapVariable),"an active VISE should not carry "+NoBootstrapVariable);
            plan.EnvironmentVariables[NoBootstrapVariable]="1";
            ApplyEnvironment(plan,true);
            Check(!plan.EnvironmentVariables.ContainsKey(NoBootstrapVariable),"an active VISE should remove a leftover "+NoBootstrapVariable);
            Check(NoBootstrapVariable=="VISE_XINPUT_NO_BOOTSTRAP","the bootstrap flag name must match adapters/xinput1_4/proxy.cpp");
            Check(ReleasesUrl=="https://github.com/letilav0/VISE/releases/latest","the releases link should point at the official VISE releases");
        }

        // --- VISE plugins and scripts: official .disabled/ toggle ---

        static void ItemsChecks(string scratch) {
            string home=Path.Combine(scratch,"home-items");
            MakeInstalledHome(home);

            var plugins=EnumeratePlugins(home);
            Check(plugins.Enabled.Contains("vise-menu.asi")&&plugins.Enabled.Contains("MyMod.asi"),"enabled plugins should be listed");
            Check(plugins.Disabled.Contains("hello.asi"),"a plugin in plugins/.disabled/ should be listed disabled");
            Check(plugins.ActiveDirectory==Path.Combine(home,"plugins")&&plugins.DisabledDirectory==Path.Combine(home,"plugins",".disabled"),"plugin folders should follow the official layout");
            Check(!plugins.Enabled.Any(name=>name.EndsWith(".json",StringComparison.OrdinalIgnoreCase)||name.EndsWith(".ini",StringComparison.OrdinalIgnoreCase)||name.EndsWith(".txt",StringComparison.OrdinalIgnoreCase)),"non-plugin files should be ignored");

            // Disable moves into .disabled (the official semantics), enable moves back.
            Check(SetPluginEnabled(home,"MyMod.asi",false),"disabling an enabled plugin should move it");
            Check(!File.Exists(Path.Combine(home,"plugins","MyMod.asi"))&&File.Exists(Path.Combine(home,"plugins",".disabled","MyMod.asi")),"a disabled plugin should sit in plugins/.disabled/");
            Check(EnumeratePlugins(home).Disabled.Contains("MyMod.asi")&&!EnumeratePlugins(home).Enabled.Contains("MyMod.asi"),"the disabled plugin should be reported disabled");
            Check(!SetPluginEnabled(home,"MyMod.asi",false),"disabling an already disabled plugin should be a no-op");
            Check(TogglePlugin(home,"MyMod.asi"),"toggling a disabled plugin should enable it");
            Check(File.Exists(Path.Combine(home,"plugins","MyMod.asi"))&&!File.Exists(Path.Combine(home,"plugins",".disabled","MyMod.asi")),"enabling should move the plugin back");

            // A legacy .off in the active folder counts as disabled and is renamed on enable.
            Put(home,"plugins/Old.asi.off","legacy disabled plugin");
            var legacy=EnumeratePlugins(home);
            Check(legacy.Disabled.Contains("Old.asi")&&!legacy.Enabled.Contains("Old.asi"),"a legacy .off plugin should be listed disabled");
            Check(SetPluginEnabled(home,"Old.asi",true),"enabling a legacy .off plugin should rename it");
            Check(File.Exists(Path.Combine(home,"plugins","Old.asi"))&&!File.Exists(Path.Combine(home,"plugins","Old.asi.off")),"the legacy .off name should be gone");

            // Both states present: a conflict, never toggled.
            Put(home,"plugins/Dup.asi","enabled copy");
            Put(home,"plugins/.disabled/Dup.asi","disabled copy");
            var dup=EnumeratePlugins(home);
            Check(dup.Conflicts.Contains("Dup.asi"),"a plugin present in both states should be a conflict");
            Expect<InvalidOperationException>(()=>SetPluginEnabled(home,"Dup.asi",false),"toggling a conflicting plugin");
            Expect<InvalidOperationException>(()=>TogglePlugin(home,"Dup.asi"),"toggling a conflicting plugin via TogglePlugin");

            // Scripts use scripts/ and scripts/.disabled/ with .luau.
            Put(home,"scripts/example.luau","-- enabled script\n");
            var scripts=EnumerateScripts(home);
            Check(scripts.Enabled.Contains("example.luau")&&scripts.Enabled.Contains("myscript.luau"),"enabled scripts should be listed enabled");
            Check(!scripts.Enabled.Any(name=>name.EndsWith(".txt",StringComparison.OrdinalIgnoreCase)),"non-script files should be ignored");
            Check(scripts.ActiveDirectory==Path.Combine(home,"scripts")&&scripts.DisabledDirectory==Path.Combine(home,"scripts",".disabled"),"script folders should follow the official layout");
            Check(SetScriptEnabled(home,"example.luau",false),"disabling a script should move it");
            Check(File.Exists(Path.Combine(home,"scripts",".disabled","example.luau"))&&!File.Exists(Path.Combine(home,"scripts","example.luau")),"a disabled script should sit in scripts/.disabled/");
            Check(EnumerateScripts(home).Disabled.Contains("example.luau"),"the disabled script should be reported disabled");
            Check(ToggleScript(home,"example.luau"),"toggling the disabled script should enable it");
            Check(File.Exists(Path.Combine(home,"scripts","example.luau")),"enabling a script should move it back");

            // Names and paths this helper refuses.
            Expect<ArgumentException>(()=>SetPluginEnabled(home,"../MyMod.asi",false),"a traversal plugin name");
            Expect<ArgumentException>(()=>SetPluginEnabled(home,"MyMod.dll",false),"a plugin name without the .asi extension");
            Expect<ArgumentException>(()=>SetScriptEnabled(home,"../../evil.luau",false),"a traversal script name");
            Expect<ArgumentException>(()=>SetScriptEnabled(home,"not-a-script.txt",false),"a script name without .luau");
            Expect<FileNotFoundException>(()=>SetPluginEnabled(home,"Missing.asi",false),"a plugin that does not exist");

            // vise.ini's plugins_dir redirects the managed folders, as VISE itself honours it.
            Put(home,"vise.ini","[vise]\ntick_hz = 60\nplugins_dir = custom/plugins\n");
            Directory.CreateDirectory(Path.Combine(home,"custom","plugins"));
            Put(home,"custom/plugins/Custom.asi","custom plugin");
            var custom=EnumeratePlugins(home);
            Check(custom.ActiveDirectory==Path.Combine(home,"custom","plugins"),"plugins_dir in vise.ini should redirect the active folder");
            Check(custom.Enabled.Contains("Custom.asi")&&!custom.Enabled.Contains("vise-menu.asi"),"the redirected folder should be the one enumerated");
            Put(home,"vise.ini","[vise]\nplugins_dir = ../escape\n");
            Expect<InvalidDataException>(()=>EnumeratePlugins(home),"a plugins_dir that escapes the VISE folder");
            Put(home,"vise.ini","[vise]\ntick_hz = 60\n# plugins_dir = ../commented\n");
            Check(EnumeratePlugins(home).ActiveDirectory==Path.Combine(home,"plugins"),"a commented plugins_dir should be ignored");

            // A junction as the plugins folder is refused, never followed.
            string linkHome=Path.Combine(scratch,"home-items-link"),target=Path.Combine(scratch,"items-link-target");
            MakeInstalledHome(linkHome);Directory.CreateDirectory(target);
            string junction=Path.Combine(linkHome,"plugins");
            // plugins/ already exists from MakeInstalledHome; move it away first so a junction can replace it.
            string moved=Path.Combine(scratch,"items-moved-plugins");Directory.Move(junction,moved);
            if(TryJunction(junction,target)) {
                try {Expect<InvalidOperationException>(()=>EnumeratePlugins(linkHome),"a junction as the plugins folder");}
                finally {RemoveJunction(junction);}
            }
            if(Directory.Exists(moved)&&!Directory.Exists(junction))Directory.Move(moved,junction);
        }

        // --- capturing in-game changes back into the stable VISE folder ---

        static void CaptureChecks(string scratch) {
            string home=Path.Combine(scratch,"home-capture"),runtime=Path.Combine(scratch,"runtime-capture");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string exe=Path.Combine(runtime,"larp.exe");
            SynchronizeRuntime(home,exe,null);

            // 1. In-game edits: vise.ini, menu settings, a new script, a new plugin, and a
            //    toggle done in the runtime folder (plugin moved into .disabled/).
            File.WriteAllText(Path.Combine(runtime,"vise.ini"),"[vise]\ntick_hz = 120\n# changed in game\n");
            File.WriteAllText(Path.Combine(runtime,"plugins","vise-menu-settings.json"),"{\"version\":1,\"ui\":{\"toggle_vk\":45}}\n");
            Put(runtime,"scripts/newscript.luau","-- added in game\n");
            Put(runtime,"plugins/NewPlugin.asi","added in game");
            // A real in-game toggle moves the plugin into .disabled/ (luau_script_manager.hpp);
            // the menu does the same for plugins (vise-manage.py `_toggle_item`).
            Directory.CreateDirectory(Path.Combine(runtime,"plugins",".disabled"));
            File.Move(Path.Combine(runtime,"plugins","vise-menu.asi"),Path.Combine(runtime,"plugins",".disabled","vise-menu.asi"));

            var captured=CaptureRuntimeChanges(home,exe,null);
            Check(File.ReadAllText(Path.Combine(home,"vise.ini")).Contains("tick_hz = 120"),"an in-game vise.ini edit should be captured into the VISE folder");
            Check(File.ReadAllText(Path.Combine(home,"plugins","vise-menu-settings.json")).Contains("45"),"in-game menu settings should be captured");
            Check(File.Exists(Path.Combine(home,"scripts","newscript.luau")),"a script added in the runtime should be captured");
            Check(File.Exists(Path.Combine(home,"plugins","NewPlugin.asi")),"a plugin added in the runtime should be captured");
            Check(File.Exists(Path.Combine(home,"plugins",".disabled","vise-menu.asi"))&&!File.Exists(Path.Combine(home,"plugins","vise-menu.asi")),"a plugin disabled in the runtime should be disabled in the VISE folder");
            Check(captured.Captured.Contains("vise.ini")&&captured.Added.Contains("scripts/newscript.luau"),"capture should report what it carried back");
            Check(captured.Conflicts.Count==0,"a clean capture should report no conflicts");
            // The runtime folder is only read.
            Check(File.ReadAllText(Path.Combine(runtime,"vise.ini")).Contains("tick_hz = 120"),"capture must not modify the runtime folder");

            // 2. A new runtime folder (a larp update) then syncs from the VISE folder and gets
            //    every captured edit, without re-running capture.
            string next=Path.Combine(scratch,"runtime-capture-next");MakeRuntime(next);
            SynchronizeRuntime(home,Path.Combine(next,"larp.exe"),null);
            Check(File.ReadAllText(Path.Combine(next,"vise.ini")).Contains("tick_hz = 120"),"the next runtime should receive the captured vise.ini");
            Check(File.Exists(Path.Combine(next,"scripts","newscript.luau"))&&File.Exists(Path.Combine(next,"plugins","NewPlugin.asi")),"the next runtime should receive scripts and plugins added in game");
            Check(File.Exists(Path.Combine(next,"plugins",".disabled","vise-menu.asi"))&&!File.Exists(Path.Combine(next,"plugins","vise-menu.asi")),"the next runtime should keep the plugin disabled as toggled in game");

            // 3. A one-sided edit in the home folder after sync is not captured away, and a
            //    runtime-only edit is still carried back.
            Put(home,"vise.ini","[vise]\ntick_hz = 144\n# edited at the launcher\n");
            Put(next,"scripts/second.luau","-- added in the second runtime\n");
            var second=CaptureRuntimeChanges(home,Path.Combine(next,"larp.exe"),null);
            Check(File.ReadAllText(Path.Combine(home,"scripts","second.luau"))=="-- added in the second runtime\n","an edit in the new runtime should be captured");
            Check(second.Added.Contains("scripts/second.luau"),"capture should report the new runtime file");
            Check(!second.Removed.Contains("scripts/second.luau"),"a script added in the runtime must not be reported removed");
            // The launcher's own edit to vise.ini in the home folder was not reverted.
            Check(File.ReadAllText(Path.Combine(home,"vise.ini")).Contains("144"),"a VISE folder edit must survive a capture of an unrelated runtime change");

            // 4. Both sides changed the same file: both copies preserved, neither overwritten.
            string third=Path.Combine(scratch,"runtime-capture-third");MakeRuntime(third);
            SynchronizeRuntime(home,Path.Combine(third,"larp.exe"),null);
            File.WriteAllText(Path.Combine(third,"vise.ini"),"[vise]\ntick_hz = 30\n# edited in the runtime\n");
            Put(home,"vise.ini","[vise]\ntick_hz = 90\n# edited in the launcher\n");
            var conflict=CaptureRuntimeChanges(home,Path.Combine(third,"larp.exe"),null);
            Check(conflict.Conflicts.Contains("vise.ini"),"a file changed on both sides should be a conflict");
            Check(File.ReadAllText(Path.Combine(home,"vise.ini")).Contains("90"),"the VISE folder's version must not be overwritten on a conflict");
            Check(File.ReadAllText(Path.Combine(third,"vise.ini")).Contains("30"),"the runtime's version must not be overwritten on a conflict");
            Check(!string.IsNullOrEmpty(conflict.BackupDirectory)&&Directory.Exists(conflict.BackupDirectory),"a conflict should preserve both versions in a backup folder");
            string homeBackup=Directory.EnumerateFiles(conflict.BackupDirectory,"home-*",SearchOption.AllDirectories).FirstOrDefault();
            string runtimeBackup=Directory.EnumerateFiles(conflict.BackupDirectory,"runtime-*",SearchOption.AllDirectories).FirstOrDefault();
            Check(homeBackup!=null&&File.ReadAllText(homeBackup).Contains("90"),"the VISE folder's version should be backed up");
            Check(runtimeBackup!=null&&File.ReadAllText(runtimeBackup).Contains("30"),"the runtime's version should be backed up");
            Check(conflict.ConflictMessage!=null&&conflict.ConflictMessage.Contains("vise.ini"),"a conflict should carry an actionable message");
            // A later sync must not silently settle the conflict by overwriting either copy.
            var afterConflict=SynchronizeRuntime(home,Path.Combine(third,"larp.exe"),null);
            Check(File.ReadAllText(Path.Combine(third,"vise.ini")).Contains("30"),"a conflict must never be silently overwritten by a later sync");
            Check(afterConflict.Conflicts.Contains("vise.ini"),"a later sync should keep reporting the unresolved conflict");

            // 5. A runtime running blocks capture (read-only guard).
            using(var handle=new FileStream(exe,FileMode.Open,FileAccess.Read,FileShare.Read|FileShare.Delete)) {
                Expect<IOException>(()=>CaptureRuntimeChanges(home,exe,null),"capturing while the runtime is in use");
            }
        }

        // --- a foreign proxy/core in the runtime is never loaded or overwritten ---

        static void CoreConflictChecks(string scratch) {
            string home=Path.Combine(scratch,"home-core"),runtime=Path.Combine(scratch,"runtime-core");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string exe=Path.Combine(runtime,"larp.exe");
            SynchronizeRuntime(home,exe,null);
            Check(IsSynchronized(home,exe)&&EnsureSynchronized(home,exe)==null,"the runtime should report synchronized after a clean copy");

            // Someone else's core binary, not what the VISE folder holds and not written by us.
            File.WriteAllText(Path.Combine(runtime,"vise_core.dll"),"a-foreign-core-dll");
            try {EnsureSynchronized(home,exe,null);throw new Exception("VISE helper self-test failed: a foreign core should fail EnsureSynchronized.");}
            catch(IOException error) {
                Check(error.Message.Contains("vise_core.dll")&&error.Message.Contains("not loading"),"the core-conflict refusal should name the file and say it will not be loaded");
            }
            Check(File.ReadAllText(Path.Combine(runtime,"vise_core.dll"))=="a-foreign-core-dll","a foreign core must not be overwritten");
            Check(ApiGuard(()=>SynchronizeRuntime(home,exe,null),"a foreign core"),"SynchronizeRuntime should also throw for the foreign core");
            Check(!IsSynchronized(home,exe),"a runtime with a foreign core must not report synchronized");

            // The same for the proxy: a foreign xinput1_4.dll beside larp.exe.
            string runtime2=Path.Combine(scratch,"runtime-core2");MakeRuntime(runtime2);
            SynchronizeRuntime(home,Path.Combine(runtime2,"larp.exe"),null);
            File.WriteAllText(Path.Combine(runtime2,"xinput1_4.dll"),"a-foreign-xinput-proxy");
            Check(ApiGuard(()=>EnsureSynchronized(home,Path.Combine(runtime2,"larp.exe"),null),"a foreign proxy"),"EnsureSynchronized should throw for a foreign proxy");
            Check(File.ReadAllText(Path.Combine(runtime2,"xinput1_4.dll"))=="a-foreign-xinput-proxy","a foreign proxy must not be overwritten");

            // A foreign proxy in the runtime is also refused when the VISE folder's proxy is
            // disabled (.off): VISE would not be loading anything, so the file is not ours to
            // replace and must not be mistaken for VISE.
            string runtime3=Path.Combine(scratch,"runtime-core3");MakeRuntime(runtime3);
            SynchronizeRuntime(home,Path.Combine(runtime3,"larp.exe"),null);
            File.WriteAllText(Path.Combine(runtime3,"vise_core.dll"),"another-foreign-core");
            Check(ApiGuard(()=>SynchronizeRuntime(home,Path.Combine(runtime3,"larp.exe"),null),"a foreign core on a second path"),"a foreign core is refused every time, not just once");
        }

        static bool ApiGuard(Action action,string what) {
            try {action();return false;}
            catch(IOException) {return true;}
        }

        // --- rollback failures must not delete the only copies of replaced files ---

        static void RollbackRetentionChecks(string scratch) {
            string home=Path.Combine(scratch,"home-rollback-retain"),runtime=Path.Combine(scratch,"runtime-rollback-retain");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            string exe=Path.Combine(runtime,"larp.exe");
            SynchronizeRuntime(home,exe,null);

            // A read-only source in the VISE folder makes the runtime copy it replaces read-only
            // too (File.Copy keeps the attribute), so the rollback's File.Copy back onto it is
            // refused: the restore genuinely fails. A folder placed where xinput1_4.dll belongs
            // then trips the failure AFTER vise.ini was updated (ordinal order: vise.ini, then
            // xinput1_4.dll), so vise.ini is the file that cannot be restored.
            string homeIni=Path.Combine(home,"vise.ini");
            File.WriteAllText(homeIni,"[vise]\ntick_hz = 200\n# new from the VISE folder\n");
            File.SetAttributes(homeIni,FileAttributes.ReadOnly);
            string runtimeProxy=Path.Combine(runtime,"xinput1_4.dll");
            string previousRuntimeIni=File.ReadAllText(Path.Combine(runtime,"vise.ini"));
            File.Delete(runtimeProxy);
            Directory.CreateDirectory(runtimeProxy);
            string failureText=null;
            try {SynchronizeRuntime(home,exe,null);throw new Exception("VISE helper self-test failed: a blocked core copy should fail.");}
            catch(IOException error) {failureText=error.Message;}

            Check(failureText.Contains("could not be restored"),"a failed restore should be reported as such");
            Check(failureText.Contains(".vise-sync-backup-"),"the message should name the kept backup folder");
            string backup=Directory.EnumerateDirectories(runtime,".vise-sync-backup-*").FirstOrDefault();
            Check(backup!=null,"a failed restore must keep the backup folder, not delete it");
            string savedIni=Directory.EnumerateFiles(backup,"*vise.ini.bak").FirstOrDefault();
            Check(savedIni!=null&&File.ReadAllText(savedIni)==previousRuntimeIni,"the kept backup must hold the file the failed run replaced");
            // The runtime's copy could not be put back; the backup is what makes it recoverable.
            Check(File.ReadAllText(Path.Combine(runtime,"vise.ini")).Contains("200"),"the unrecoverable file is still the updated one");

            // With the blocker gone and the read-only attribute cleared, the same sync succeeds
            // and the earlier kept backup is left for the player rather than silently removed.
            Directory.Delete(runtimeProxy);
            File.SetAttributes(homeIni,FileAttributes.Normal);
            var recovered=SynchronizeRuntime(home,exe,null);
            Check(recovered.Added>0&&File.Exists(runtimeProxy),"a retry after the blocker is gone should complete");
            Check(File.ReadAllText(Path.Combine(runtime,"vise.ini")).Contains("200"),"the retry should apply the VISE folder's configuration");
        }

        // --- plugins_dir/scripts_dir redirects are copied and captured like the defaults ---

        static void CustomAreaChecks(string scratch) {
            string home=Path.Combine(scratch,"home-custom-area"),runtime=Path.Combine(scratch,"runtime-custom-area");
            MakeInstalledHome(home);
            MakeRuntime(runtime);
            Put(home,"vise.ini","[vise]\ntick_hz = 60\nplugins_dir = custom/plugins\nscripts_dir = custom/luau\n");
            Put(home,"custom/plugins/Custom.asi","custom plugin from home");
            Put(home,"custom/luau/custom.luau","-- custom script from home\n");
            string exe=Path.Combine(runtime,"larp.exe");
            var synced=SynchronizeRuntime(home,exe,null);
            Check(File.Exists(Path.Combine(runtime,"custom","plugins","Custom.asi")),"a plugin in a custom plugins_dir must be copied into the runtime");
            Check(File.Exists(Path.Combine(runtime,"custom","luau","custom.luau")),"a script in a custom scripts_dir must be copied into the runtime");
            Check(synced.Skipped.All(rel=>!rel.StartsWith("custom/",StringComparison.OrdinalIgnoreCase)),"custom-folder files should not be skipped");
            Check(IsSynchronized(home,exe),"a runtime carrying the custom folders should report synchronized");
            // A toggle in the custom folder follows the official .disabled/ move semantics.
            Check(SetPluginEnabled(home,"Custom.asi",false),"a plugin in a custom plugins_dir should toggle");
            Check(File.Exists(Path.Combine(home,"custom","plugins",".disabled","Custom.asi")),"the custom plugin should move into custom/plugins/.disabled/");
            SynchronizeRuntime(home,exe,null);
            Check(File.Exists(Path.Combine(runtime,"custom","plugins",".disabled","Custom.asi"))&&!File.Exists(Path.Combine(runtime,"custom","plugins","Custom.asi")),"the custom plugin toggle should reach the runtime");

            // In game the player adds a script and edits the settings in the custom folders;
            // capture carries both back into the stable home and the next runtime inherits them.
            Put(runtime,"custom/luau/ingame.luau","-- added in game\n");
            Put(runtime,"custom/plugins/Added.asi","added plugin in game");
            var captured=CaptureRuntimeChanges(home,exe,null);
            Check(captured.Conflicts.Count==0,"custom-folder capture should report no conflicts");
            Check(File.Exists(Path.Combine(home,"custom","luau","ingame.luau")),"a script added in a custom scripts_dir in game must be captured");
            Check(File.ReadAllText(Path.Combine(home,"custom","plugins","Added.asi"))=="added plugin in game","a plugin added in a custom plugins_dir in game must be captured");
            var next=Path.Combine(scratch,"runtime-custom-area-next");
            MakeRuntime(next);
            string nextExe=Path.Combine(next,"larp.exe");
            SynchronizeRuntime(home,nextExe,null);
            Check(File.Exists(Path.Combine(next,"custom","luau","ingame.luau")),"the next runtime must receive the captured custom-folder script");
            Check(File.Exists(Path.Combine(next,"custom","plugins","Added.asi")),"the next runtime must receive the captured custom-folder plugin");
            Check(File.Exists(Path.Combine(next,"custom","plugins",".disabled","Custom.asi")),"the next runtime must keep the custom-folder plugin disabled");
            Check(File.Exists(Path.Combine(next,"plugins","vise-menu.asi")),"the standard folders must still be copied alongside a custom folder");
            Check(IsSynchronized(home,nextExe),"the next runtime with custom folders should report synchronized");

            // Protected or unsafe redirects are refused before anything is copied.
            foreach(string bad in new[] {"plugins_dir = larp-vendor/plugins","plugins_dir = runtime/plugins","plugins_dir = shader-replace/x","plugins_dir = licenses/x","scripts_dir = ..","scripts_dir = .","scripts_dir = tools","plugins_dir = /absolute"}) {
                Put(home,"vise.ini","[vise]\ntick_hz = 60\n"+bad+"\n");
                Check(Refused(()=>SynchronizeRuntime(home,exe,null)),"a protected plugins_dir/scripts_dir must be refused: "+bad);
                Check(Refused(()=>CaptureRuntimeChanges(home,exe,null)),"capture must refuse a protected plugins_dir/scripts_dir: "+bad);
            }
            Put(home,"vise.ini","[vise]\ntick_hz = 60\nplugins_dir = custom/plugins\nscripts_dir = custom/luau\n");
            SynchronizeRuntime(home,exe,null);
            Check(IsSynchronized(home,exe),"restoring the valid redirect should sync again");
        }

        static bool Refused(Action action) {
            try {action();return false;}
            catch(IOException) {return true;}
            catch(InvalidDataException) {return true;}
            catch(InvalidOperationException) {return true;}
        }

        // --- licence notices the official installer does not copy ---

        static void NoticeChecks(string scratch) {
            // The official Install-VISE.cmd does not copy the bundle's licenses/ folder into
            // its target (the real 1.0.1 install leaves no licenses/ behind), so InstallVise
            // copies the checksummed notices itself. The synthetic bundle + an installed
            // home exercises the same call without running any installer.
            string bundleDir=MakeFreshBundle(scratch,"bundle-notices");
            var bundle=VerifyBundle(bundleDir);
            Check(bundle.ChecksummedFiles.Contains("licenses/VISE.txt")&&bundle.ChecksummedFiles.Contains("licenses/Luau.txt"),"the bundle's notice files should be checksummed");
            string home=Path.Combine(scratch,"home-notices");
            MakeInstalledHome(home);
            // The real 1.0.1 installer leaves no licenses/ folder in its target; remove the
            // fixture's copy so the helper starts from the same state.
            if(Directory.Exists(Path.Combine(home,"licenses")))Directory.Delete(Path.Combine(home,"licenses"),true);
            Check(!Directory.Exists(Path.Combine(home,"licenses")),"the fixture home starts without a licenses folder, as a real install leaves it");
            var copied=CopyBundleNotices(bundle,home,null);
            Check(copied.Copied.Length==2&&copied.Kept.Length==0,"both official notices should be copied");
            Check(File.ReadAllText(Path.Combine(home,"licenses","VISE.txt"))=="MIT fixture notice\n","the notice bytes should be the bundle's");
            Check(File.ReadAllText(Path.Combine(home,"licenses","Luau.txt"))=="Luau fixture notice\n","every checksummed notice should arrive");
            // The notices travel with the binaries into the runtime.
            string runtime=Path.Combine(scratch,"runtime-notices");MakeRuntime(runtime);
            SynchronizeRuntime(home,Path.Combine(runtime,"larp.exe"),null);
            Check(File.Exists(Path.Combine(runtime,"licenses","VISE.txt"))&&File.Exists(Path.Combine(runtime,"licenses","Luau.txt")),"the notices should sit beside the copied VISE binaries in the runtime");
            Check(IsSynchronized(home,Path.Combine(runtime,"larp.exe")),"a runtime with the notices should be synchronized");
            // A second pass is a no-op: identical notices are reported copied, nothing rewritten.
            var again=CopyBundleNotices(bundle,home,null);
            Check(again.Copied.Length==2&&again.Kept.Length==0,"identical notices should be accepted without a conflict");
            // A notice the player changed is never overwritten, and is reported as kept.
            File.WriteAllText(Path.Combine(home,"licenses","VISE.txt"),"player altered notice");
            var kept=CopyBundleNotices(bundle,home,null);
            Check(kept.Kept.Contains("licenses/VISE.txt")&&kept.Copied.Contains("licenses/Luau.txt"),"an altered notice should be kept, not overwritten");
            Check(File.ReadAllText(Path.Combine(home,"licenses","VISE.txt"))=="player altered notice","the player's altered notice must stay");
            // A notice name that is a link is refused rather than followed: the file behind
            // it must not be written through.
            string linked=Path.Combine(scratch,"notice-link-target.txt");
            File.WriteAllText(linked,"target");
            string linkPath=Path.Combine(home,"licenses","Luau.txt");
            File.Delete(linkPath);
            bool made=false;
            try {made=CreateFileLink(linkPath,linked);} catch(IOException) {} catch(UnauthorizedAccessException) {}
            if(made) {
                var withLink=CopyBundleNotices(bundle,home,null);
                Check(withLink.Kept.Contains("licenses/Luau.txt"),"a linked notice should not be touched");
                Check(File.ReadAllText(linked)=="target","a linked file behind a notice name must not be written through");
            }
        }
    }

    // ----------------------------------------------------------------------
    // Self-test entry point, called from LarpLauncher.SelfTest()
    // ----------------------------------------------------------------------

    internal static void SelfTest() {
        Vise.SelfTest();
        // The native mods checks are part of Vise.SelfTest's ModsChecks run, which uses
        // the same scratch root, so nothing else is needed here.
    }
}
