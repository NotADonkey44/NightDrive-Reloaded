using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

// A shipped package is read-only. Dependencies and the runtime copy they load
// are installed together per user, independently of saves and graphics caches.
internal static class LarpRuntimeStore {
    // A single-file bundle extracts its contents to a temporary folder, so
    // AppDomain.BaseDirectory does not point at the launcher the person started. The
    // runtime payload ships beside the executable, so resolve it from the executable's
    // own path. ProcessPath reports the bundle, not the extraction folder.
    static string AppDirectory {
        get {
            var exe=Environment.ProcessPath;
            return string.IsNullOrEmpty(exe)
                ?AppDomain.CurrentDomain.BaseDirectory
                :Path.GetDirectoryName(exe);
        }
    }
    internal static string Resolve(string appRoot) {
        var asm=Assembly.GetExecutingAssembly();
        string manifest;
        using(var stream=asm.GetManifestResourceStream("larp-payload.txt"))
        using(var reader=new StreamReader(stream))manifest=reader.ReadToEnd();
        var rows=manifest.Split(new[]{'\r','\n'},StringSplitOptions.RemoveEmptyEntries);
        string id;
        // Keep paths within the .NET Framework path limit even with variant folders.
        // The short directory key is never used in place of the full per-file hashes.
        using(var sha=SHA256.Create())id=Hex(sha.ComputeHash(Encoding.UTF8.GetBytes(manifest))).Substring(0,32);
        string root=Directory.CreateDirectory(Path.Combine(appRoot,"larp-runtimes")).FullName;
        string target=Path.Combine(root,id);
        using(var mutex=new Mutex(false,@"Local\NightDriveLarpPayload"+id)) {
            try{mutex.WaitOne();}catch(AbandonedMutexException){}
            try {
                var files=rows.Select(row=>new KeyValuePair<string,string>(row.Substring(65),row.Substring(0,64))).ToArray();
                if(files.All(f=>Matches(Path.Combine(target,f.Key),f.Value)))return Path.Combine(target,"larp.exe");
                if(Directory.Exists(target))throw new IOException("Installed larp runtime failed verification. Close the title and remove this runtime folder to reinstall: "+target);
                string payload=Path.Combine(AppDirectory,"runtime");
                string stage=Directory.CreateDirectory(Path.Combine(root,Guid.NewGuid().ToString("N"))).FullName;
                try {
                    foreach(var f in files) {
                        string dest=Path.Combine(stage,f.Key);
                        Directory.CreateDirectory(Path.GetDirectoryName(dest));
                        File.Copy(Path.Combine(payload,f.Key),dest);
                        if(!Matches(dest,f.Value))throw new IOException("Launcher package file failed verification: "+f.Key);
                    }
                    Directory.Move(stage,target);
                } finally {if(Directory.Exists(stage))Directory.Delete(stage,true);}
                return Path.Combine(target,"larp.exe");
            } finally {mutex.ReleaseMutex();}
        }
    }
    // The vendor components (D3D12, DLSS, FSR, DittoSR, SDL) are the same files whoever
    // loads them, so they live once under larp-vendor/<package hash> and each runtime build
    // points at that copy instead of keeping its own. Before, every build's runtime folder
    // held a full set: eighteen builds was 1.9 GB of duplicates, and each new build
    // downloaded and re-verified them all again.
    internal static string VendorRoot(string appRoot) {
        return Directory.CreateDirectory(Path.Combine(appRoot,"larp-vendor")).FullName;
    }
    static string Hex(byte[] bytes){return BitConverter.ToString(bytes).Replace("-","");}
    static bool Matches(string file,string expected) {
        if(!File.Exists(file)||(File.GetAttributes(file)&FileAttributes.ReparsePoint)!=0)return false;
        using(var stream=File.OpenRead(file))using(var sha=SHA256.Create())return Hex(sha.ComputeHash(stream))==expected;
    }
}
