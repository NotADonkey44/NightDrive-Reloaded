using System;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Threading;
using System.Diagnostics;

// Vendor files are fetched only on explicit Play/preparation, never bundled.
internal static class VendorSetup {
    internal const string VisualCppHelp="https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist";
    internal sealed class NeedsVisualCpp : IOException {
        internal NeedsVisualCpp() : base("Install the current Microsoft Visual C++ Redistributable (x64), then try again: "+VisualCppHelp) {}
    }
    internal sealed class Package {
        internal readonly string Name, Url, Hash;
        internal readonly string[][] Files;
        internal Package(string name,string url,string hash,params string[] files) {
            Name=name; Url=url; Hash=hash; Files=files.Select(row=>row.Split('|')).ToArray();
        }
        internal bool Ready(string dir) { return Files.All(row=>Matches(Path.Combine(dir,row[0]),row[2])); }
        internal Package Select(string name,Func<string[],bool> include,Func<string,string> destination) {
            return new Package(name,Url,Hash,Files.Where(include).Select(row=>String.Join("|",destination(row[0]),row[1],row[2])).ToArray());
        }
    }
    static readonly Package[] Packages={
        new Package("Microsoft Direct3D 12 Agility 1.614.1",
            "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.614.1/microsoft.direct3d.d3d12.1.614.1.nupkg",
            "9880AA91602DD51DD6CF7911A2BCA7A2323513B15338573CDE014B3356EEAFF2",
            "D3D12/D3D12Core.dll|build/native/bin/x64/D3D12Core.dll|8A23D826B25B4329522FF451CB52B7F2B34D7F2913CFEB878371CE8BD765FE2D",
            "D3D12/microsoft-d3d12-license.txt|LICENSE.txt|5239850894610071566F7ECEE0B751FDE43C862032D92B99D7D0F596B3433EBD"),
        new Package("Microsoft DirectX Shader Compiler 1.9.2602",
            "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.9.2602/dxc_2026_02_20.zip",
            "A1E89031421CF3C1FCA6627766AB3020CA4F962AC7E2CAA7FAB2B33A8436151E",
            "dxcompiler.dll|bin/x64/dxcompiler.dll|B86A738ECE4C05DBE2D9BBB29668A2CCB28A0740773C9B027CDC61E8D07B4D75",
            "dxil.dll|bin/x64/dxil.dll|058F2F52A680C38B223A5615B7DF969DEF21F77E577562E5099D971DEDE992DE",
            "notices/DXC-LICENSE-LLVM.txt|LICENSE-LLVM.txt|729615317E28DD03907E46F0FC3B5E88F7853CEE61D1A1471D2749335516B46F",
            "notices/DXC-LICENSE-MS.txt|LICENSE-MS.txt|734F72F239FE7B07B4C7203F294C1A7CE27095687278BAB7E56D630D7C672963",
            "notices/DXC-LICENSE-MIT.txt|LICENSE-MIT.txt|903DF5512F7D02609FED0C780A9B704F5A3EEB6E4D84EBE42A29845C81899A3C"),
        new Package("Microsoft DirectStorage 1.4.0",
            "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.directstorage/1.4.0/microsoft.direct3d.directstorage.1.4.0.nupkg",
            "0838E7F71B14ACFBD1AC7ECC5E943F6C95E4F4E679E8A67F8FF6E7C102414321",
            "dstorage.dll|native/bin/x64/dstorage.dll|7F8D110FFF4AABA15BA50135DAF0584FAA098942DC24F5853ABFC66BD617E19D",
            "dstoragecore.dll|native/bin/x64/dstoragecore.dll|7A5D3C9B5DEE9AC9AC10AF6761F5BB46B498F57C45B87BFA50AAF95210490CD8",
            "notices/DirectStorage-LICENSE.txt|LICENSE.txt|BB689ACFF3C600D66216DAB91DFCEC34016CB0B7DFFD7A19BD8B761DF7932803",
            "notices/DirectStorage-LICENSE-CODE.txt|LICENSE-CODE.txt|903DF5512F7D02609FED0C780A9B704F5A3EEB6E4D84EBE42A29845C81899A3C"),
        new Package("NVIDIA Streamline 2.14.16",
            "https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip",
            "32041E51DB0CAB709A271B72A352281B690C2ABBD669A827809401A5DD23956B",
            "streamline/license.txt|license.txt|7B6F23E7D6F3AD6292F9308D2B42CDC3D82AE4E9B2ABB55F230279D83BEDD43D",
            "streamline/nis.license.txt|bin/x64/nis.license.txt|F80ECFBCE8A84A5B4C1C59DC5A9F0EE9CF5A989C9FBA3A9486EE874F7595A454",
            "streamline/nvngx_dlss.dll|bin/x64/nvngx_dlss.dll|D00B5B0AB29C3CA101B70C3A5ECB3A01B7EF33766A3383A28A18623083E6123E",
            "streamline/nvngx_dlss.license.txt|bin/x64/nvngx_dlss.license.txt|3027F23CA5A46DD9CB8183FBD522983A86F64D7DAAC5982912BF9F214671F294",
            "streamline/nvngx_dlssg.dll|bin/x64/nvngx_dlssg.dll|8D59D49B36410DD6B62FEF2503A5871D347415BD85D943FA0848563A95DD50C7",
            "streamline/reflex.license.txt|bin/x64/reflex.license.txt|EBF83C07FB3B2939908C3795D887AFDE3161C89A28BA391724EFC784CE1BDABE",
            "streamline/sl.common.dll|bin/x64/sl.common.dll|38EEA3B4209AFC455636EA372B5933D65FCC13BECEC6C84D101DCFC4D8648F75",
            "streamline/sl.dlss.dll|bin/x64/sl.dlss.dll|18871EEA87C90345DA97D8109FAA81EA7D5840E8D99B51B55B0E46CFA177F84E",
            "streamline/sl.dlss_g.dll|bin/x64/sl.dlss_g.dll|3ED9538DF724993BEA8A050195A6A78B9C8C8A566D5B05ADE477AAB3C390E90F",
            "streamline/sl.interposer.dll|bin/x64/sl.interposer.dll|B1D7395AEBD7B9722841D64DCF7433680020B6A8E421F851C16D5BA0C2182EDF",
            "streamline/sl.pcl.dll|bin/x64/sl.pcl.dll|5698C38E722318681F215C9FE68E45B9BEDD51378ACC699D8EEE26E961E57770",
            "streamline/sl.reflex.dll|bin/x64/sl.reflex.dll|443577E869352436FF7EC8F4D9C90418D3E95368436CE219261E0F4F07A38122"),
    };
    internal static Package Nvidia { get { return Packages[3]; } }
    static bool Matches(string file,string hash) {
        if(!File.Exists(file))return false;
        using(var data=File.OpenRead(file))using(var sha=System.Security.Cryptography.SHA256.Create())
            return String.Equals(BitConverter.ToString(sha.ComputeHash(data)).Replace("-",""),hash,StringComparison.OrdinalIgnoreCase);
    }
    internal static bool Ready(string dir) { return Packages.All(p=>p.Ready(dir)); }
    static void CheckVisualCpp() {
        // The executable and Streamline use the system x64 VC++ runtime. Don't
        // install a system component silently or elevate the launcher itself.
        var minimum=new Version(14,52,37029);
        foreach(var name in new[]{"vcruntime140.dll","vcruntime140_1.dll","msvcp140.dll"}) {
            var path=Path.Combine(Environment.SystemDirectory,name);
            if(!File.Exists(path))throw new NeedsVisualCpp();
            var v=FileVersionInfo.GetVersionInfo(path);
            if(new Version(v.FileMajorPart,v.FileMinorPart,v.FileBuildPart)<minimum)throw new NeedsVisualCpp();
        }
    }
    internal static void Ensure(string dir,Action<string> log) {
        Ensure(dir,Packages,log,true);
    }
    internal static void Ensure(string dir,System.Collections.Generic.IEnumerable<Package> packages,Action<string> log,bool checkVisualCpp) {
        if(checkVisualCpp)CheckVisualCpp();
        using(var mutex=new Mutex(false,@"Local\VictoryNightDriveVendorSetup")) {
            try {mutex.WaitOne();}catch(AbandonedMutexException){}
            try {
                foreach(var p in packages)if(!p.Ready(dir))Install(dir,p,log);
            }finally{mutex.ReleaseMutex();}
        }
    }
    // Downloads through HttpClient rather than the obsolete WebClient. The file is written
    // to the staging folder first; the caller verifies its checksum before anything from it
    // is installed, so a truncated or substituted download cannot end up in the runtime.
    static void Download(Uri url,string target) {
        using(var client=new HttpClient()) {
            client.Timeout=TimeSpan.FromMinutes(10);
            client.DefaultRequestHeaders.UserAgent.ParseAdd("NightDrive");
            using(var response=client.GetAsync(url,HttpCompletionOption.ResponseHeadersRead).GetAwaiter().GetResult()) {
                if(!response.IsSuccessStatusCode)throw new IOException("Download failed ("+((int)response.StatusCode)+" "+response.ReasonPhrase+"): "+url);
                using(var from=response.Content.ReadAsStreamAsync().GetAwaiter().GetResult())
                using(var to=File.Create(target))from.CopyTo(to);
            }
        }
    }
    static void Install(string dir,Package p,Action<string> log) {
        var stage=Directory.CreateDirectory(Path.Combine(dir,".setup-"+Guid.NewGuid().ToString("N"))).FullName;
        try {
            log("Downloading "+p.Name+" from its publisher…");
            var archive=Path.Combine(stage,"download.zip");
            Download(new Uri(p.Url),archive);
            if(!Matches(archive,p.Hash))throw new IOException("Download checksum did not match. Nothing from this download was installed.");
            using(var zip=p.Files.All(row=>row[1]=="")?null:new ZipArchive(File.OpenRead(archive),ZipArchiveMode.Read)) {
                foreach(var row in p.Files) {
                    // Open named entries only; no archive-controlled output paths.
                    var target=Path.Combine(stage,row[0]);
                    Directory.CreateDirectory(Path.GetDirectoryName(target));
                    if(zip==null)File.Copy(archive,target);
                    else {
                        var entry=zip.GetEntry(row[1]);
                        if(entry==null)throw new IOException("Expected file missing: "+row[1]);
                        using(var from=entry.Open())using(var to=File.Create(target))from.CopyTo(to);
                    }
                    if(!Matches(target,row[2]))throw new IOException("File checksum did not match: "+row[0]);
                }
            }
            foreach(var row in p.Files) {
                var target=Path.Combine(dir,row[0]);
                if(Matches(target,row[2]))continue;
                Directory.CreateDirectory(Path.GetDirectoryName(target));
                var file=Path.Combine(stage,row[0]);
                if(File.Exists(target))File.Replace(file,target,null);else File.Move(file,target);
            }
            log(p.Name+" is ready.");
        }catch(Exception ex){throw new IOException("Could not set up "+p.Name+": "+ex.Message+" Try Play or preparation again.",ex);}
        finally{Directory.Delete(stage,true);}
    }
}
